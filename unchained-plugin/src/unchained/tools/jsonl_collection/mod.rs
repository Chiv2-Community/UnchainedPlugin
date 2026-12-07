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
use pending::Pending;
mod rotate;
pub use rotate::RotateError;
mod mutation;
mod snapshot;
mod watch;
use file::FileStamp;
pub(crate) use mutation::WriteStatus;
use parking_lot::{Mutex, RwLock};
use serde::{de::DeserializeOwned, Serialize};
pub use snapshot::{JsonlEntry, RecordPosition, Snapshot};
use std::{
    hash::Hash,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
pub(crate) use watch::{watch_file, WatchTask};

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
    /// Some or all bytes may have reached disk. Reconcile before retrying.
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
    watch: watch::WatchTask,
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
        if self.watch.stopped() {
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
        if self.watch.stopped() {
            return Err(InsertError::Rejected("JSONL worker stopped".into()));
        }
        self.inner.enqueue(value)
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
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        if path.file_name().is_none() || options.check_interval.is_zero() {
            return Err("expected a filename and positive refresh interval".into());
        }
        let inner = Arc::new(CollectionData::new(path, indexes, validate, observe, options));
        let watch = watch::start(inner.clone(), options.check_interval, wait)?;
        Ok(Self { inner, watch })
    }
}

type Indexer<I, T> = dyn Fn(&T, &mut dyn FnMut(I)) + Send + Sync;
type Validator<T> = fn(&mut T) -> Result<(), &'static str>;
// Previous snapshot, incoming records, replacement (rather than append), initial load.
type Observer<I, T> = fn(&Snapshot<I, T>, &[JsonlEntry<T>], bool, bool);
/// Retain the last published snapshot for reconciliation while a load error blocks reads.
struct CollectionState<I, T> {
    snapshot: Snapshot<I, T>,
    load_error: Option<String>,
    pending: std::collections::VecDeque<Pending>,
    needs_separator: bool,
}

pub(crate) struct CollectionData<I, T> {
    path: PathBuf,
    indexes: Box<Indexer<I, T>>,
    validate: Validator<T>,
    observe: Observer<I, T>,
    wake: Arc<tokio::sync::Notify>,
    file: Mutex<FileStamp>,
    pub(crate) options: CollectionOptions,
    state: RwLock<CollectionState<I, T>>,
}
impl<I: Eq + Hash, T: DeserializeOwned> CollectionData<I, T> {
    pub(crate) fn new<V: IntoIterator<Item = I>>(
        path: PathBuf,
        indexes: impl Fn(&T) -> V + Send + Sync + 'static,
        validate: Validator<T>,
        observe: Observer<I, T>,
        options: CollectionOptions,
    ) -> Self {
        Self {
            path,
            indexes: Box::new(move |v, emit| indexes(v).into_iter().for_each(emit)),
            validate,
            observe,
            wake: Default::default(),
            file: Mutex::new(FileStamp::default()),
            options,
            state: RwLock::new(CollectionState {
                pending: Default::default(),
                needs_separator: false,
                snapshot: Snapshot::default(),
                load_error: Some("loading".into()),
            }),
        }
    }
    pub(crate) fn check_line_size(&self, value: &T) -> Result<(), InsertError>
    where
        T: Serialize,
    {
        self.options.encode(value).map(|_| ())
    }
    pub(crate) fn reload(&self, force: bool) -> Result<(), String> {
        self.refresh(&mut self.file.lock(), force)
    }
    pub(crate) fn read<R>(&self, f: impl FnOnce(&Snapshot<I, T>) -> R) -> Result<R, String> {
        let state = self.state.read();
        match &state.load_error {
            Some(e) => Err(e.clone()),
            None => Ok(f(&state.snapshot)),
        }
    }
    fn last_position(&self) -> Option<RecordPosition> {
        let state = self.state.read();
        let entries = state.snapshot.entries();
        entries[..entries.len() - state.pending.len()]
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
        let full = force || self.state.read().load_error.is_some();
        let startup = file.initial_load();
        let update = file.read_changes(&self.path, self.options, self.last_position(), full, self.validate);
        if completed.is_empty() && matches!(update, Ok(file::Update::Unchanged)) {
            return Ok(());
        }
        let mut state = self.state.write();
        let n = state.pending.len();
        let mut tail = state.snapshot.detach_pending(n, &*self.indexes).into_iter();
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
                if state.load_error.as_ref() != Some(&e) {
                    log::error!("Cannot load {}: {e}", self.path.display());
                }
                Err(e)
            }
        };
        state.load_error = loaded.as_ref().err().cloned();
        state.needs_separator = file.needs_separator();
        for result in completed {
            let item = state.pending.pop_front().expect("pending insert");
            tail.next();
            let _ = item.done.send(result.and_then(|pos| {
                loaded
                    .as_ref()
                    .map(|_| pos)
                    .map_err(|e| InsertError::Unconfirmed(e.clone()))
            }));
        }
        for mut entry in tail {
            entry.metadata = state.project(entry.metadata.byte_length);
            state.snapshot.push(entry, &*self.indexes);
        }
        loaded
    }
}

#[cfg(test)]
mod tests;
