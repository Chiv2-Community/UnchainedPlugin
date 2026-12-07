//! A watched JSON Lines collection. `index_of: fn(&T) -> I` derives an index
//! value from each record. Multiple records can have the same index value.
//! Single-result queries prefer the last matching line; multi-result queries
//! return matches in file order. A replacement establishes a new order and
//! invalidates previously returned positions.
//!
//! [`JsonlCollection::open`] uses the default limits and refresh interval.
//! Pass [`CollectionOptions`] to [`JsonlCollection::open_with_options`] to
//! override them per file. A malformed or oversized record makes queries fail
//! until a valid update is loaded. An initially missing file is empty; to clear
//! a populated file, atomically replace it with an empty one.
//!
//! ```no_run
//! use UnchainedPlugin::unchained::tools::jsonl_collection::{CollectionLimits, CollectionOptions, JsonlCollection};
//!
//! let options = CollectionOptions {
//!     limits: CollectionLimits { max_entries: 500, max_file_bytes: 65_536, max_line_bytes: 256 },
//!     ..Default::default()
//! };
//! let records = JsonlCollection::open_with_options("scores.jsonl", |score: &u32| *score, options)?;
//! let position = records.insert(42)?;
//! assert_eq!(records.get_one(&42)?.unwrap().metadata, position);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
#![warn(missing_docs)]
mod file;
mod rotate;
pub use rotate::RotateError;
mod snapshot;
#[cfg(test)]
mod tests;
mod watch;
use file::sidecar;
use file::FileStamp;
use parking_lot::{Mutex, RwLock};
use serde::{de::DeserializeOwned, Serialize};
pub use snapshot::{JsonlEntry, RecordPosition, Snapshot};
use std::{
    hash::Hash,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

/// Inclusive limits applied to both incoming files and local inserts.
#[derive(Debug, Clone, Copy)]
pub struct CollectionLimits {
    /// Maximum number of records (default: 100,000).
    pub max_entries: usize,
    /// Maximum total file size including all line endings (default: 16 MiB).
    pub max_file_bytes: u64,
    /// Maximum bytes per record excluding the final LF, if any (default: 16 KiB).
    /// A CR preceding LF counts toward this limit.
    pub max_line_bytes: u64,
}
impl Default for CollectionLimits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_file_bytes: 16 * 1024 * 1024,
            max_line_bytes: 16 * 1024,
        }
    }
}
/// Settings captured when a collection opens.
#[derive(Debug, Clone, Copy)]
pub struct CollectionOptions {
    /// Capacity allowed for this collection.
    pub limits: CollectionLimits,
    /// Time between fallback checks when no event arrives. Must be positive; defaults to five minutes.
    pub check_interval: Duration,
}
impl Default for CollectionOptions {
    fn default() -> Self {
        Self {
            limits: Default::default(),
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

type Validator<T> = fn(&mut T) -> Result<(), &'static str>;
// Previous snapshot, incoming records, replacement (rather than append), initial load.
type Observer<I, T> = fn(&Snapshot<I, T>, &[JsonlEntry<T>], bool, bool);
/// Retain the last published snapshot for reconciliation while a load error blocks reads.
struct CollectionState<I, T> {
    snapshot: Snapshot<I, T>,
    load_error: Option<String>,
}

struct Inner<I, T> {
    path: PathBuf,
    index_of: fn(&T) -> I,
    validate: Validator<T>,
    observe: Observer<I, T>,
    file: Mutex<FileStamp>,
    limits: CollectionLimits,
    state: RwLock<CollectionState<I, T>>,
}
impl<I: Eq + Hash, T: DeserializeOwned> Inner<I, T> {
    fn last_position(&self) -> Option<RecordPosition> {
        self.state.read().snapshot.entries().last().map(|e| e.metadata)
    }
    fn refresh(&self, file: &mut FileStamp, force: bool) -> Result<(), String> {
        let full = force || self.state.read().load_error.is_some();
        let startup = !file.published;
        match file.read_changes(&self.path, self.limits, self.last_position(), full, self.validate) {
            Ok(Some(update)) => {
                file.published = true;
                (self.observe)(&self.state.read().snapshot, &update.entries, update.replace, startup);
                if update.replace {
                    let mut next = Snapshot::default();
                    next.extend(update.entries, self.index_of);
                    let previous = std::mem::replace(
                        &mut *self.state.write(),
                        CollectionState {
                            snapshot: next,
                            load_error: None,
                        },
                    );
                    drop(previous);
                } else {
                    let mut state = self.state.write();
                    state.snapshot.extend(update.entries, self.index_of);
                    state.load_error = None;
                }
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(e) => {
                let mut state = self.state.write();
                if state.load_error.as_ref() != Some(&e) {
                    log::error!("Cannot load {}: {e}", self.path.display());
                }
                state.load_error = Some(e.clone());
                Err(e)
            }
        }
    }
}

/// A live, indexed view of a JSONL file. Queries read memory; dropping it stops the watcher.
pub struct JsonlCollection<I, T> {
    inner: Arc<Inner<I, T>>,
    watch: watch::WatchTask,
}
impl<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Send + Sync + 'static> JsonlCollection<I, T> {
    /// Open with default options and wait for the initial load attempt.
    pub fn open(path: impl AsRef<Path>, index_of: fn(&T) -> I) -> Result<Self, String> {
        Self::open_with_options(path, index_of, Default::default())
    }
    /// Open with default capacity limits and a custom fallback interval.
    pub fn open_with_interval(
        path: impl AsRef<Path>,
        index_of: fn(&T) -> I,
        check_interval: Duration,
    ) -> Result<Self, String> {
        Self::open_with_options(
            path,
            index_of,
            CollectionOptions {
                check_interval,
                ..Default::default()
            },
        )
    }
    /// Open with per-file limits and a fallback interval. `index_of` derives the index value for each record.
    /// Setup errors are returned here; file load errors are reported by queries so the watcher can recover.
    pub fn open_with_options(
        path: impl AsRef<Path>,
        index_of: fn(&T) -> I,
        options: CollectionOptions,
    ) -> Result<Self, String> {
        Self::start(path, index_of, options, |_| Ok(()), |_, _, _, _| {}, true)
    }
    /// Watches even an initially malformed file. Queries return the load error until repair.
    pub(crate) fn start(
        path: impl AsRef<Path>,
        index_of: fn(&T) -> I,
        options: CollectionOptions,
        validate: Validator<T>,
        observe: Observer<I, T>,
        wait: bool,
    ) -> Result<Self, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        if path.file_name().is_none() || options.check_interval.is_zero() {
            return Err("expected a filename and positive refresh interval".into());
        }
        let inner = Arc::new(Inner {
            path,
            index_of,
            validate,
            observe,
            file: Mutex::new(FileStamp::default()),
            limits: options.limits,
            state: RwLock::new(CollectionState {
                snapshot: Snapshot::default(),
                load_error: Some("loading".into()),
            }),
        });
        let watch = watch::start(inner.clone(), options.check_interval, wait)?;
        Ok(Self { inner, watch })
    }
    /// Run related lookups against the same validated snapshot without filesystem I/O.
    /// The callback holds a read lock; do not call back into this collection.
    pub fn read<R>(&self, f: impl FnOnce(&Snapshot<I, T>) -> R) -> Result<R, String> {
        if self.watch.stopped() {
            return Err("JSONL watcher stopped".into());
        }
        let state = self.inner.state.read();
        match &state.load_error {
            Some(e) => Err(e.clone()),
            None => Ok(f(&state.snapshot)),
        }
    }
    /// Append and sync one record under the sibling `.lock` file, then publish its position.
    /// Cooperating writers serialize; an interrupted append is not crash-atomic.
    pub fn insert(&self, mut value: T) -> Result<RecordPosition, InsertError>
    where
        T: Serialize,
    {
        (self.inner.validate)(&mut value).map_err(|e| InsertError::Rejected(e.into()))?;
        let guard = sidecar(&self.inner.path)
            .and_then(|f| {
                f.lock()?;
                Ok(f)
            })
            .map_err(|e| InsertError::Rejected(e.to_string()))?;
        let mut file = self.inner.file.lock();
        self.inner.refresh(&mut file, false).map_err(InsertError::Rejected)?;
        let result = file.append(&self.inner.path, self.inner.limits, self.inner.last_position(), &value);
        let loaded = self.inner.refresh(&mut file, false);
        drop(guard);
        result?;
        loaded.map_err(InsertError::Unconfirmed)?;
        self.inner
            .state
            .read()
            .snapshot
            .entries()
            .last()
            .map(|e| e.metadata)
            .ok_or_else(|| InsertError::Unconfirmed("record missing after append".into()))
    }
    /// Return an owned entry by zero-based line number, or `None` if out of range.
    pub fn get_by_line(&self, n: usize) -> Result<Option<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.entries().get(n).cloned())
    }
    /// Return the last entry with this index value.
    pub fn get_one(&self, index: &I) -> Result<Option<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.get_one_where(index, |_| true)
    }
    /// Return all entries with this index value, in file order.
    pub fn get_all(&self, index: &I) -> Result<Vec<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.get_all_where(index, |_| true)
    }
    /// Search entries with this index value backward and return the first predicate match.
    pub fn get_one_where(
        &self,
        index: &I,
        mut p: impl FnMut(&JsonlEntry<T>) -> bool,
    ) -> Result<Option<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.matching(index).rfind(|e| p(e)).cloned())
    }
    /// Return predicate matches for this index value in file order.
    pub fn get_all_where(
        &self,
        index: &I,
        mut p: impl FnMut(&JsonlEntry<T>) -> bool,
    ) -> Result<Vec<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.matching(index).filter(|e| p(e)).cloned().collect())
    }
    /// Search all entries backward and return the first predicate match.
    pub fn find(&self, mut p: impl FnMut(&JsonlEntry<T>) -> bool) -> Result<Option<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.entries().iter().rfind(|e| p(e)).cloned())
    }
    /// Return predicate matches across the collection in file order.
    pub fn filter(&self, mut p: impl FnMut(&JsonlEntry<T>) -> bool) -> Result<Vec<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.entries().iter().filter(|e| p(e)).cloned().collect())
    }
}
