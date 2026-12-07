//! A watched JSON Lines collection. `index_of` returns zero or more index values per record.
//! Multiple records can have the same index value.
//! Single-result queries prefer the last matching line; multi-result queries
//! return matches in file order. A replacement establishes a new order and
//! invalidates previously returned positions. Locally queued entries follow confirmed
//! entries. Their positions are provisional until the insert receipt confirms persistence.
//!
//! [`JsonlCollection::open`] uses the default limits and refresh interval.
//! Pass [`CollectionOptions`] to [`JsonlCollection::open_with_options`] to
//! override them per file. A malformed or oversized record makes queries fail
//! until a valid update is loaded. An initially missing file is empty; to clear
//! a populated file, atomically replace it with an empty one.
//!
//! ```no_run
//! use UnchainedPlugin::unchained::tools::jsonl_collection::{CollectionOptions, JsonlCollection};
//!
//! let options = CollectionOptions {
//!     max_entries: 500,
//!     max_file_bytes: 65_536,
//!     max_line_bytes: 256,
//!     ..Default::default()
//! };
//! let records = JsonlCollection::open_with_options("scores.jsonl", |score: &u32| [*score], options)?;
//! let position = records.insert(42)?.wait()?;
//! assert_eq!(records.get_one(&42)?.unwrap().metadata, position);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![warn(missing_docs)]
mod file;
mod pending;
pub use pending::InsertReceipt;
pub use pending::UpdateReceipt;
use pending::{Completion, Pending};
mod rotate;
pub use rotate::{RotateError, RotationPolicy};
mod mutation;
mod snapshot;
mod watch;
use file::FileStamp;
use parking_lot::{Condvar, Mutex, RwLock};
use serde::{de::DeserializeOwned, Serialize};
pub use snapshot::{JsonlEntry, RecordPosition, Snapshot};
use std::{
    collections::VecDeque,
    ffi::OsStr,
    hash::Hash,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// Per-file limits and fallback synchronization interval. Limits are inclusive.
#[derive(Debug, Clone, Copy)]
pub struct CollectionOptions {
    /// Maximum number of records (default: 100,000).
    pub max_entries: usize,
    /// Maximum total file size including all line endings (default: 16 MiB).
    pub max_file_bytes: u64,
    /// Maximum bytes per record excluding the final LF, if any (default: 16 KiB).
    /// A CR preceding LF counts toward this limit.
    pub max_line_bytes: u64,
    /// Time between fallback checks. Must be positive; defaults to five minutes.
    pub check_interval: Duration,
}
impl Default for CollectionOptions {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_file_bytes: 16 * 1024 * 1024,
            max_line_bytes: 16 * 1024,
            check_interval: Duration::from_secs(300),
        }
    }
}
/// Outcome of an unsuccessful insert.
#[derive(Debug, PartialEq, Eq)]
pub enum InsertError {
    /// Adding a record would exceed `max_entries`.
    MaxEntriesExceeded,
    /// The serialized record, excluding its LF, exceeds `max_line_bytes`.
    EntryLineByteLimitExceeded,
    /// The resulting file, including required line separators, would exceed `max_file_bytes`.
    MaxFileBytesExceeded,
    /// Rejected before any record bytes were written.
    Rejected(String),
    /// An append or archive operation may have reached disk. Reconcile before retrying.
    Unconfirmed(String),
}

impl std::fmt::Display for InsertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MaxEntriesExceeded => f.write_str("JSONL entry count exceeds limit"),
            Self::EntryLineByteLimitExceeded => f.write_str("JSONL record exceeds size limit"),
            Self::MaxFileBytesExceeded => f.write_str("JSONL file exceeds size limit"),
            Self::Rejected(e) => write!(f, "insert rejected: {e}"),
            Self::Unconfirmed(e) => write!(f, "insert not confirmed: {e}"),
        }
    }
}
impl std::error::Error for InsertError {}

/// A live, indexed view of a JSONL file. Queries read memory; dropping it stops the watcher.
pub struct JsonlCollection<I, T> {
    inner: Arc<CollectionData<I, T>>,
    _watch: watch::WatchTask,
}

/// Optional write policies for a watched collection.
pub struct WritePolicy<T> {
    /// Archive policy for inserts that exceed the file's count or byte limit.
    /// If archive publication is unconfirmed, reconcile both files before reopening
    /// the collection to reenable automatic rotation.
    pub rotation: Option<RotationPolicy<T>>,
    /// Treat an equivalent confirmed record as a successful insert. Equivalent
    /// records must share at least one index. Only confirmed records can satisfy a receipt.
    pub equivalent: Option<fn(&T, &T) -> bool>,
}

impl<T> Default for WritePolicy<T> {
    fn default() -> Self {
        Self {
            rotation: None,
            equivalent: None,
        }
    }
}

impl<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Send + Sync + 'static> JsonlCollection<I, T> {
    /// Open with default options and wait for the initial load attempt.
    pub fn open<V: IntoIterator<Item = I>>(
        path: impl AsRef<Path>,
        index_of: impl Fn(&T) -> V + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::open_with_options(path, index_of, Default::default())
    }
    /// Index each record under every distinct value returned by `index_of`. A record with
    /// no index values remains available by line and by unindexed queries. The extractor
    /// must return the same index values whenever called with the same record.
    /// Setup errors are returned here; file load errors are reported by queries so the watcher can recover.
    pub fn open_with_options<V: IntoIterator<Item = I>>(
        path: impl AsRef<Path>,
        index_of: impl Fn(&T) -> V + Send + Sync + 'static,
        options: CollectionOptions,
    ) -> Result<Self, String> {
        Self::start(path, index_of, options, |_| Ok(()), |_, _, _, _| {}, true)
    }
    /// Run related lookups against the same validated snapshot without filesystem I/O.
    /// The callback holds a read lock; do not call back into this collection.
    pub fn read<R>(&self, f: impl FnOnce(&Snapshot<I, T>) -> R) -> Result<R, String> {
        if self.inner.progress.lock().stopped {
            return Err("JSONL watcher stopped".into());
        }
        self.inner.read(f)
    }
    /// Publish an insert in memory and enqueue it for the background writer. No file I/O.
    /// Pending entries follow confirmed records; their positions can change on refresh.
    /// Keep the collection alive and wait on the receipt when durability matters.
    /// Dropping the collection cancels outstanding work; a crash can lose pending entries.
    pub fn insert(&self, mut value: T) -> Result<InsertReceipt, InsertError>
    where
        T: Serialize,
    {
        (self.inner.validate)(&mut value).map_err(|e| InsertError::Rejected(e.into()))?;
        if self.inner.progress.lock().stopped {
            return Err(InsertError::Rejected("JSONL worker stopped".into()));
        }
        self.inner.enqueue(value)
    }
    /// Queue an edit of all confirmed matches. The edit runs on the writer
    /// against the latest locked file, after any earlier queued writes.
    /// Returning `None` leaves a record unchanged. Do not reenter the collection.
    pub fn update(
        &self,
        index: I,
        edit: impl Fn(&T) -> Option<T> + Send + Sync + 'static,
    ) -> Result<UpdateReceipt, String>
    where
        T: Serialize,
    {
        if self.inner.progress.lock().stopped {
            return Err("JSONL worker stopped".into());
        }
        let validate = self.inner.validate;
        let options = self.inner.options;
        self.inner.enqueue_update(index, move |value| {
            let Some(mut value) = edit(value) else { return Ok(None) };
            validate(&mut value)?;
            options.encode(&value).map(Some).map_err(|e| e.to_string())
        })
    }
    /// Whether any writes are waiting for confirmation.
    pub fn has_pending_writes(&self) -> bool {
        !self.inner.progress.lock().receipts.is_empty()
    }
    /// Wait at most `timeout` for a usable snapshot and for the queue to drain.
    /// Reports write errors until a new batch is queued.
    pub fn flush(&self, timeout: Duration) -> Result<(), String> {
        let data = &self.inner;
        let mut guard = data.progress.lock();
        let wait = data.updated.wait_while_for(
            &mut guard,
            |progress| !progress.stopped && (!progress.receipts.is_empty() || progress.load_error.is_some()),
            timeout,
        );
        if guard.stopped {
            Err("JSONL worker stopped".into())
        } else if let Some(error) = &guard.write_error {
            Err(error.clone())
        } else if wait.timed_out() {
            Err(guard
                .load_error
                .clone()
                .unwrap_or_else(|| "JSONL flush timed out".into()))
        } else {
            Ok(())
        }
    }
    /// Move matching entries to `destination` in file order and return the number moved.
    /// `predicate` sees current source positions; for example, `|e| e.metadata.line_index < 1000`.
    /// Do not call back into the collection from the predicate.
    ///
    /// An existing destination must be a regular JSONL file. Its bytes are preserved and
    /// the moved records are appended, inserting a separating LF if needed. Archive size
    /// is independent of the source limits. No matches leave both data files unchanged.
    /// Only confirmed records can be rotated. Wait on insert receipts to include pending records.
    /// On success, source positions and the index reflect the remaining records.
    ///
    /// Uses both sidecar locks; contention returns [`RotateError::Rejected`]. Each file
    /// is replaced atomically, destination first. An interruption between replacements
    /// can leave duplicates; reconcile before retrying [`RotateError::Archived`].
    pub fn rotate(
        &self,
        destination: impl AsRef<Path>,
        predicate: impl FnMut(&JsonlEntry<T>) -> bool,
    ) -> Result<usize, RotateError> {
        rotate::rotate(self, destination.as_ref(), predicate)
    }
}
impl<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Clone + Send + Sync + 'static> JsonlCollection<I, T> {
    /// Return an owned entry by zero-based line number, or `None` if out of range.
    pub fn get_by_line(&self, n: usize) -> Result<Option<JsonlEntry<T>>, String> {
        self.read(|s| s.entries().get(n).cloned())
    }
    /// Return the last entry with this index value.
    pub fn get_one(&self, index: &I) -> Result<Option<JsonlEntry<T>>, String> {
        self.get_one_where(index, |_| true)
    }
    /// Return all entries with this index value, in file order.
    pub fn get_all(&self, index: &I) -> Result<Vec<JsonlEntry<T>>, String> {
        self.get_all_where(index, |_| true)
    }
    /// Search entries with this index value backward and return the first predicate match.
    pub fn get_one_where(
        &self,
        index: &I,
        mut p: impl FnMut(&JsonlEntry<T>) -> bool,
    ) -> Result<Option<JsonlEntry<T>>, String> {
        self.read(|s| s.matching(index).rfind(|e| p(e)).cloned())
    }
    /// Return predicate matches for this index value in file order.
    pub fn get_all_where(
        &self,
        index: &I,
        mut p: impl FnMut(&JsonlEntry<T>) -> bool,
    ) -> Result<Vec<JsonlEntry<T>>, String> {
        self.read(|s| s.matching(index).filter(|e| p(e)).cloned().collect())
    }
    /// Search all entries backward and return the first predicate match.
    pub fn find(&self, mut p: impl FnMut(&JsonlEntry<T>) -> bool) -> Result<Option<JsonlEntry<T>>, String> {
        self.read(|s| s.entries().iter().rfind(|e| p(e)).cloned())
    }
    /// Return predicate matches across the collection in file order.
    pub fn filter(&self, mut p: impl FnMut(&JsonlEntry<T>) -> bool) -> Result<Vec<JsonlEntry<T>>, String> {
        self.read(|s| s.entries().iter().filter(|e| p(e)).cloned().collect())
    }
}

impl<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Send + Sync + 'static> JsonlCollection<I, T> {
    /// Watches even an initially malformed file. Queries return the load error until repair.
    pub(crate) fn start<V: IntoIterator<Item = I>>(
        path: impl AsRef<Path>,
        indexes: impl Fn(&T) -> V + Send + Sync + 'static,
        options: CollectionOptions,
        validate: Validator<T>,
        observe: Observer<I, T>,
        wait: bool,
    ) -> Result<Self, String> {
        Self::start_with_policy(path, indexes, options, validate, observe, wait, WritePolicy::default())
    }

    /// Start a watched collection with record validation, a load observer, and write policies.
    /// If `wait` is true, wait for the first load attempt, even if the file cannot be read.
    /// Callbacks must not call back into this collection.
    pub fn start_with_policy<V: IntoIterator<Item = I>>(
        path: impl AsRef<Path>,
        indexes: impl Fn(&T) -> V + Send + Sync + 'static,
        options: CollectionOptions,
        validate: Validator<T>,
        observe: Observer<I, T>,
        wait: bool,
        policy: WritePolicy<T>,
    ) -> Result<Self, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        if path.file_name().is_none() || options.check_interval.is_zero() {
            return Err("expected a filename and positive refresh interval".into());
        }
        let inner = Arc::new(CollectionData::new(path, indexes, validate, observe, options, policy));
        let watch = watch::start(inner.clone(), options.check_interval, wait)?;
        Ok(Self { inner, _watch: watch })
    }
}

type Indexer<I, T> = dyn Fn(&T, &mut dyn FnMut(I)) + Send + Sync;
type Validator<T> = fn(&mut T) -> Result<(), &'static str>;
// Previous snapshot, incoming records, replacement (rather than append), initial load.
type Observer<I, T> = fn(&Snapshot<I, T>, &[JsonlEntry<T>], bool, bool);
/// Retain the last published snapshot for reconciliation while a load error blocks reads.
struct CollectionState<I, T> {
    snapshot: Snapshot<I, T>,
    pending: VecDeque<Pending<I, T>>,
    pending_inserts: usize,
    rotation_error: Option<String>,
    needs_separator: bool,
}

// Lock after state when both are needed. Never held across callbacks or I/O.
// Receipts follow pending queue order but can be disconnected without state.
struct Progress {
    load_error: Option<String>,
    write_error: Option<String>,
    receipts: VecDeque<Completion>,
    stopped: bool,
}

struct CollectionData<I, T> {
    path: PathBuf,
    indexes: Box<Indexer<I, T>>,
    validate: Validator<T>,
    observe: Observer<I, T>,
    wake: Arc<tokio::sync::Notify>,
    file: Mutex<FileStamp>,
    options: CollectionOptions,
    policy: WritePolicy<T>,
    progress: Mutex<Progress>,
    updated: Condvar,
    state: RwLock<CollectionState<I, T>>,
    #[cfg(test)]
    fail_remove_after_archive: std::sync::atomic::AtomicBool,
}
impl<I: Eq + Hash, T: DeserializeOwned> CollectionData<I, T> {
    fn new<V: IntoIterator<Item = I>>(
        path: PathBuf,
        indexes: impl Fn(&T) -> V + Send + Sync + 'static,
        validate: Validator<T>,
        observe: Observer<I, T>,
        options: CollectionOptions,
        policy: WritePolicy<T>,
    ) -> Self {
        Self {
            path,
            indexes: Box::new(move |v, emit| indexes(v).into_iter().for_each(emit)),
            validate,
            observe,
            wake: Default::default(),
            file: Mutex::new(FileStamp::default()),
            options,
            policy,
            progress: Mutex::new(Progress {
                load_error: Some("loading".into()),
                write_error: None,
                receipts: VecDeque::new(),
                stopped: false,
            }),
            updated: Default::default(),
            #[cfg(test)]
            fail_remove_after_archive: Default::default(),
            state: RwLock::new(CollectionState {
                pending: Default::default(),
                pending_inserts: 0,
                rotation_error: None,
                needs_separator: false,
                snapshot: Snapshot::default(),
            }),
        }
    }
    fn read<R>(&self, f: impl FnOnce(&Snapshot<I, T>) -> R) -> Result<R, String> {
        let state = self.state.read();
        let error = {
            let progress = self.progress.lock();
            if progress.stopped {
                return Err("JSONL watcher stopped".into());
            }
            progress.load_error.clone()
        };
        match error {
            Some(e) => Err(e),
            None => Ok(f(&state.snapshot)),
        }
    }
    fn last_position(&self) -> Option<RecordPosition> {
        let state = self.state.read();
        let entries = state.snapshot.entries();
        entries[..entries.len() - state.pending_inserts]
            .last()
            .map(|e| e.metadata)
    }
    fn refresh(&self, file: &mut FileStamp, force: bool) -> Result<(), String> {
        self.reconcile(file, force, Vec::new())
    }
    fn reconcile(
        &self,
        file: &mut FileStamp,
        force: bool,
        completed: Vec<Result<RecordPosition, InsertError>>,
    ) -> Result<(), String> {
        let full = force || self.progress.lock().load_error.is_some();
        let startup = file.initial_load();
        let last = self.last_position();
        let unterminated = last.filter(|_| !completed.is_empty() && file.needs_separator());
        let update = file.read_changes(&self.path, self.options, last, full, self.validate);
        if completed.is_empty() && matches!(update, Ok(file::Update::Unchanged)) {
            return Ok(());
        }
        let mut state = self.state.write();
        let n = state.pending_inserts;
        let tail = if matches!(update, Ok(file::Update::Unchanged)) {
            state.snapshot.discard_pending(n, completed.len(), &*self.indexes);
            Vec::new()
        } else {
            state.snapshot.detach_pending(n)
        };
        let confirmed = completed.len();
        // The run may have supplied the missing LF after matching this record.
        let terminated = match &update {
            Ok(file::Update::Replace(entries)) => unterminated.and_then(|mut pos| {
                pos.byte_length += 1;
                entries.get(pos.line_index).map(|e| e.metadata).filter(|&p| p == pos)
            }),
            _ => None,
        };
        let loaded = match update {
            Ok(file::Update::Replace(entries)) => {
                (self.observe)(&state.snapshot, &entries, true, startup);
                let mut next = Snapshot::default();
                next.extend(entries, &*self.indexes);
                state.snapshot = next;
                Ok(())
            }
            Ok(file::Update::Append(entries)) => {
                (self.observe)(&state.snapshot, &entries, false, false);
                state.snapshot.extend(entries, &*self.indexes);
                Ok(())
            }
            Ok(file::Update::Unchanged) => Ok(()),
            Err(e) => {
                let changed = self.progress.lock().load_error.as_ref() != Some(&e);
                if changed {
                    log::error!("Cannot load {}: {e}", self.path.display());
                }
                Err(e)
            }
        };
        state.needs_separator = file.needs_separator();
        for _ in 0..confirmed {
            let Some(Pending::Insert { .. }) = state.pending.pop_front() else {
                unreachable!("completed insert must be the first queued write");
            };
            state.pending_inserts -= 1;
        }
        for mut entry in tail.into_iter().skip(confirmed) {
            entry.metadata = state.project(entry.metadata.byte_length);
            state.snapshot.push(entry, &*self.indexes);
        }
        self.progress.lock().load_error = loaded.as_ref().err().cloned();
        for result in completed {
            let result = result.and_then(|pos| {
                loaded
                    .as_ref()
                    .map(|_| {
                        if Some(pos) == unterminated {
                            terminated.unwrap_or(pos)
                        } else {
                            pos
                        }
                    })
                    .map_err(|e| InsertError::Unconfirmed(e.clone()))
            });
            self.finish_write(result, |done, result| {
                let Completion::Insert(done) = done else { unreachable!() };
                let _ = done.send(result);
            });
        }
        self.updated.notify_all();
        loaded
    }

    fn finish_write<R, E: std::fmt::Display>(&self, result: Result<R, E>, send: impl FnOnce(Completion, Result<R, E>)) {
        let message = result.as_ref().err().map(|error| {
            let message = format!("JSONL write not confirmed for {}: {error}", self.path.display());
            log::error!("{message}");
            message
        });
        let mut progress = self.progress.lock();
        if message.is_some() {
            progress.write_error = message;
        }
        send(
            progress.receipts.pop_front().expect("receipt for completed write"),
            result,
        );
    }
}

/// Whether the filename ends in the reserved `.lock` suffix, ignoring ASCII case.
pub(crate) fn has_lock_suffix(filename: &OsStr) -> bool {
    filename
        .as_encoded_bytes()
        .last_chunk::<5>()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".lock"))
}

#[cfg(test)]
mod tests;
