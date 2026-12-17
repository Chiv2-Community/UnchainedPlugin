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
pub use pending::UpdateReceipt;
mod rotate;
pub use rotate::{RotateError, RotationPolicy};
mod mutation;
mod snapshot;
use snapshot::Rows;
use super::file_sync;
pub(crate) use super::file_sync::has_lock_suffix;
use file::FileStamp;
use parking_lot::{Condvar, Mutex, RwLock};
use serde::{de::DeserializeOwned, Serialize};
pub use snapshot::{JsonlEntry, RecordPosition, Snapshot};
use std::{
    collections::{HashMap, VecDeque},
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
            check_interval: file_sync::DEFAULT_CHECK_INTERVAL,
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

/// A live JSONL collection with a primary key `K`, secondary indexes `I`, and record value `V`.
/// Unkeyed collections use `()` and keep duplicate inserts. Queries read memory.
pub struct JsonlCollection<K, I, V> {
    inner: Arc<Inner<K, I, V>>,
    _watch: file_sync::WatchTask,
}

/// Optional write policies for a watched collection.
pub struct WritePolicy<K, T> {
    /// Archive policy for inserts that exceed the file's count or byte limit.
    /// If archive publication is unconfirmed, reconcile both files before reopening
    /// the collection to reenable automatic rotation.
    pub rotation: Option<RotationPolicy<T>>,
    /// Stable primary key of a validated record. Inserts reuse the first confirmed row
    /// with this key, independently of secondary indexes. Existing duplicate rows remain
    /// readable. The key must survive serialization, and edits cannot change it.
    /// `None` keeps plain append semantics.
    pub key: Option<fn(&T) -> K>,
}

impl<K, T> Default for WritePolicy<K, T> {
    fn default() -> Self {
        Self {
            rotation: None,
            key: None,
        }
    }
}

impl<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Send + Sync + 'static> JsonlCollection<(), I, T> {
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
        Self::start_with_policy(
            path,
            index_of,
            options,
            |_| Ok(()),
            |_, _, _| {},
            true,
            WritePolicy::default(),
        )
    }
}
impl<
        K: Eq + Hash + Send + Sync + 'static,
        I: Hash + Eq + Send + Sync + 'static,
        T: DeserializeOwned + Send + Sync + 'static,
    > JsonlCollection<K, I, T>
{
    /// Run related lookups against the same validated snapshot without filesystem I/O.
    /// The callback holds a read lock; do not call back into this collection.
    pub fn read<R>(&self, f: impl FnOnce(&Snapshot<K, I, T>) -> R) -> Result<R, String> {
        let state = self.inner.state.read();
        let progress = self.inner.progress.lock();
        if progress.stopped {
            return Err("JSONL watcher stopped".into());
        }
        if let Some(error) = &progress.load_error {
            return Err(error.clone());
        }
        drop(progress);
        Ok(f(&Snapshot {
            key_of: self.inner.policy.key,
            by_key: &state.by_key,
            confirmed: &state.confirmed,
            pending: Some(&state.pending),
        }))
    }
    /// Whether any writes are waiting for confirmation.
    pub fn has_pending_writes(&self) -> bool {
        !self.inner.progress.lock().pending.is_empty()
    }
    /// Wait at most `timeout` for a usable snapshot and for the queue to drain.
    /// Reports write errors until a new batch is queued.
    pub fn flush(&self, timeout: Duration) -> Result<(), String> {
        file_sync::blocking_wait(|| {
            let data = &self.inner;
            let mut guard = data.progress.lock();
            let wait = data.updated.wait_while_for(
                &mut guard,
                |progress| !progress.stopped && (!progress.pending.is_empty() || progress.load_error.is_some()),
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
        })
    }
}
impl<
        K: Eq + Hash + Send + Sync + 'static,
        I: Hash + Eq + Send + Sync + 'static,
        T: DeserializeOwned + Clone + Send + Sync + 'static,
    > JsonlCollection<K, I, T>
{
    /// Look up the first confirmed row by primary key, then scan queued inserts in FIFO order.
    /// Returns `None` for a missing key or an unkeyed collection.
    pub fn get_by_key(&self, key: &K) -> Result<Option<JsonlEntry<T>>, String> {
        self.read(|s| s.get_by_key(key).cloned())
    }

    /// Return an owned entry by zero-based line number, or `None` if out of range.
    pub fn get_by_line(&self, n: usize) -> Result<Option<JsonlEntry<T>>, String> {
        self.read(|s| {
            s.confirmed
                .entries
                .get(n)
                .or_else(|| s.pending?.entries.get(n.checked_sub(s.confirmed.entries.len())?))
                .cloned()
        })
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
        self.read(|s| s.entries().rfind(|e| p(e)).cloned())
    }
    /// Return predicate matches across the collection in file order.
    pub fn filter(&self, mut p: impl FnMut(&JsonlEntry<T>) -> bool) -> Result<Vec<JsonlEntry<T>>, String> {
        self.read(|s| s.entries().filter(|e| p(e)).cloned().collect())
    }
}

impl<
        K: Eq + Hash + Send + Sync + 'static,
        I: Hash + Eq + Send + Sync + 'static,
        T: DeserializeOwned + Send + Sync + 'static,
    > JsonlCollection<K, I, T>
{
    /// Start a watched collection with record validation, a load observer, and write policies.
    /// If `wait` is true, wait for the first load attempt, even if the file cannot be read.
    /// Callbacks must not call back into this collection.
    pub fn start_with_policy<V: IntoIterator<Item = I>>(
        path: impl AsRef<Path>,
        indexes: impl Fn(&T) -> V + Send + Sync + 'static,
        options: CollectionOptions,
        validate: Validator<T>,
        observe: Observer<K, I, T>,
        wait: bool,
        policy: WritePolicy<K, T>,
    ) -> Result<Self, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        if path.file_name().is_none() || options.check_interval.is_zero() {
            return Err("expected a filename and positive refresh interval".into());
        }
        let inner = Arc::new(Inner {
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
                pending: VecDeque::new(),
                stopped: false,
            }),
            updated: Default::default(),
            #[cfg(test)]
            fail_remove_after_archive: Default::default(),
            state: RwLock::new(CollectionState {
                rotation_error: None,
                needs_separator: false,
                by_key: HashMap::new(),
                confirmed: Rows::default(),
                pending: Rows::default(),
            }),
        });
        let worker = Worker(inner.clone());
        let watch = file_sync::watch(inner.path.clone(), inner.wake.clone(), wait, move |force| {
            let shared = &worker.0;
            shared.sync_pass(&mut shared.file.lock(), force)
        })?;
        Ok(Self { inner, _watch: watch })
    }
}

/// Release pending receipts and wake waiters even if the watch task is cancelled.
struct Worker<K, I, T>(Arc<Inner<K, I, T>>);

impl<K, I, T> Drop for Worker<K, I, T> {
    fn drop(&mut self) {
        let mut progress = self.0.progress.lock();
        progress.stopped = true;
        let pending = std::mem::take(&mut progress.pending);
        drop(progress);
        self.0.updated.notify_all();
        drop(pending);
    }
}

type Indexer<I, T> = dyn Fn(&T, &mut dyn FnMut(I)) + Send + Sync;
type Validator<T> = fn(&mut T) -> Result<(), &'static str>;
/// How incoming records relate to the previous confirmed snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadChange {
    /// Startup load, including recovery from an invalid initial file.
    Initial,
    /// New records following the confirmed rows.
    Append,
    /// A full reload superseding the previous confirmed rows.
    Replace,
}
type Observer<K, I, T> = fn(&Snapshot<K, I, T>, &[JsonlEntry<T>], LoadChange);
/// Retain the last published snapshot for reconciliation while a load error blocks reads.
struct CollectionState<K, I, T> {
    by_key: HashMap<K, usize>,
    confirmed: Rows<I, T>,
    pending: Rows<I, T>,
    rotation_error: Option<String>,
    needs_separator: bool,
}

// Lock after state when both are needed. Never held across callbacks or I/O.
// Each operation owns its receipt. Stopping the worker disconnects them all.
struct Progress<K, I, T> {
    load_error: Option<String>,
    write_error: Option<String>,
    pending: VecDeque<Arc<Pending<K, I, T>>>,
    stopped: bool,
}

struct Inner<K, I, T> {
    path: PathBuf,
    indexes: Box<Indexer<I, T>>,
    validate: Validator<T>,
    observe: Observer<K, I, T>,
    wake: Arc<tokio::sync::Notify>,
    file: Mutex<FileStamp>,
    options: CollectionOptions,
    policy: WritePolicy<K, T>,
    progress: Mutex<Progress<K, I, T>>,
    updated: Condvar,
    state: RwLock<CollectionState<K, I, T>>,
    #[cfg(test)]
    fail_remove_after_archive: std::sync::atomic::AtomicBool,
}
impl<K: Eq + Hash, I: Eq + Hash, T: DeserializeOwned> Inner<K, I, T> {
    fn last_position(&self) -> Option<RecordPosition> {
        self.state.read().confirmed.entries.last().map(|e| e.metadata)
    }
    fn refresh(&self, file: &mut FileStamp, force: bool) -> Result<(), String> {
        self.reconcile(file, force, Vec::new())
    }
    fn reconcile(
        &self,
        file: &mut FileStamp,
        force: bool,
        completed: Vec<pending::CompletedInsert<'_>>,
    ) -> Result<(), String> {
        let full = force || self.progress.lock().load_error.is_some();
        let update = file.read_changes(&self.path, self.options, self.last_position(), full, self.validate);
        if completed.is_empty() && matches!(update, Ok(None)) {
            return Ok(());
        }
        let mut state = self.state.write();
        state.pending.discard_pending(completed.len(), &*self.indexes);
        let separator = file.needs_separator();
        let loaded = match update {
            Ok(Some((change, entries))) => {
                (self.observe)(
                    &Snapshot {
                        key_of: self.policy.key,
                        by_key: &state.by_key,
                        confirmed: &state.confirmed,
                        pending: None,
                    },
                    &entries,
                    change,
                );
                if change != LoadChange::Append {
                    state.confirmed = Rows::default();
                    state.by_key.clear();
                }
                for entry in entries {
                    if let Some(key) = self.policy.key {
                        state
                            .by_key
                            .entry(key(&entry.value))
                            .or_insert(entry.metadata.line_index);
                    }
                    state.confirmed.push(entry, &*self.indexes);
                }
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(e) => {
                let changed = self.progress.lock().load_error.as_ref() != Some(&e);
                if changed {
                    log::error!("Cannot load {}: {e}", self.path.display());
                }
                Err(e)
            }
        };
        state.needs_separator = separator;
        let last = state.confirmed.entries.last().map(|e| e.metadata);
        state.pending.rebase_pending(last, separator);
        self.progress.lock().load_error = loaded.as_ref().err().cloned();
        for (done, result) in completed {
            let result = result.and_then(|pos| {
                loaded.as_ref().map_err(|e| InsertError::Unconfirmed(e.clone()))?;
                // The confirmed length includes any LF supplied by a later append in the run.
                state
                    .confirmed
                    .entries
                    .get(pos.line_index)
                    .map(|e| e.metadata)
                    .ok_or_else(|| InsertError::Unconfirmed("record missing after append".into()))
            });
            self.finish_write(done, result);
        }
        self.updated.notify_all();
        loaded
    }

    fn finish_write<R, E: std::fmt::Display>(
        &self,
        done: &std::sync::mpsc::Sender<Result<R, E>>,
        result: Result<R, E>,
    ) {
        let message = result.as_ref().err().map(|error| {
            let message = format!("JSONL write not confirmed for {}: {error}", self.path.display());
            log::error!("{message}");
            message
        });
        let mut progress = self.progress.lock();
        if message.is_some() {
            progress.write_error = message;
        }
        progress.pending.pop_front().expect("completed write");
        let _ = done.send(result);
    }
}

#[cfg(test)]
mod tests;
