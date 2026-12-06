//! A watched, ordered collection backed by one JSON value per line.
use parking_lot::{Mutex, RwLock};
use serde::{de::DeserializeOwned, Serialize};
use serde_jsonlines::BufReadExt;
use std::{
    collections::HashMap,
    hash::Hash,
    path::PathBuf,
    sync::{mpsc, Arc},
    thread,
    time::Duration,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
    time::SystemTime,
};

pub const MAX_ENTRIES: usize = 100_000;
pub(crate) const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 16 * 1024;
pub(crate) fn sidecar(path: &Path) -> io::Result<File> {
    // Atomic replacement changes the data file's identity. Keep its lock at a stable path.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_added_extension("lock"))
}
fn get_file_metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta)),
        Ok(_) => Err(format!("JSONL file {} is not a regular file", path.display())),
        Err(err) if err.kind() == io::ErrorKind::NotFound && path.parent().is_some_and(Path::is_dir) => Ok(None),
        Err(err) => Err(format!("Cannot inspect {}: {err}", path.display())),
    }
}

pub fn get_modified_time(path: &Path) -> Result<Option<SystemTime>, String> {
    get_file_metadata(path)?
        .map(|meta| meta.modified())
        .transpose()
        .map_err(|e| e.to_string())
}

fn ends_with_newline(file: &mut File, end: u64) -> io::Result<bool> {
    if end == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(end - 1))?;
    let mut byte = [0];
    file.read_exact(&mut byte)?;
    Ok(byte == [b'\n'])
}

fn read_records<T: DeserializeOwned>(
    validate: fn(&mut T) -> Result<(), &'static str>,
    start: u64,
    file: &mut File,
    len: u64,
    terminated: bool,
    previous_records: usize,
) -> Result<Vec<JsonlEntry<T>>, String> {
    let mut records = BufReader::new(file).take(len).json_lines::<T>();
    let mut remaining = len;
    let mut entries = Vec::new();
    while let Some(record) = records.next() {
        let after = records.get_ref().limit();
        let line = previous_records + entries.len() + 1;
        if remaining - after > MAX_LINE_BYTES as u64 + u64::from(after != 0 || terminated) {
            return Err(format!("line {line}: record exceeds size limit"));
        }
        if line > MAX_ENTRIES {
            return Err("Too many JSONL records".into());
        }
        let mut value = record.map_err(|e| format!("line {line}: invalid JSONL record: {e}"))?;
        validate(&mut value).map_err(|e| format!("line {line}: {e}"))?;
        entries.push(JsonlEntry {
            value,
            metadata: RecordPosition {
                line_index: line - 1,
                byte_offset: start + len - remaining,
                byte_length: remaining - after,
            },
        });
        remaining = after;
    }
    if remaining != 0 {
        return Err("JSONL file changed during read".into());
    }
    Ok(entries)
}

/// Only a replacement or an edit to existing records needs a full parse. Keep the
/// file ID (not an open handle) so Windows can replace the file between reads.
#[derive(Default)]
pub(crate) struct Cursor {
    published: bool,
    id: Option<(u64, u64)>,
    pub modified_time: Option<SystemTime>,
    len: u64,
    records: usize,
    terminated: bool,
}

pub(crate) struct Update<T> {
    pub replace: bool,
    pub entries: Vec<JsonlEntry<T>>,
}

impl Cursor {
    pub(crate) fn read_changes<T: DeserializeOwned>(
        &mut self,
        path: &Path,
        full: bool,
        validate: fn(&mut T) -> Result<(), &'static str>,
    ) -> Result<Option<Update<T>>, String> {
        let Some(_) = get_file_metadata(path)? else {
            self.id = None;
            if self.modified_time.is_some() {
                return Err(format!("JSONL file {} disappeared; restore the file", path.display()));
            }
            return Ok(full.then(|| Update {
                replace: true,
                entries: Vec::new(),
            }));
        };
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        // Identity, size, timestamp and bytes must describe the same open file across rename-over.
        #[cfg(unix)]
        let id = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(windows)]
        let id = {
            let info = winapi_util::file::information(&file).map_err(|e| e.to_string())?;
            (info.volume_serial_number(), info.file_index())
        };
        let modified_time = meta.modified().map_err(|e| e.to_string())?;
        let len = meta.len();
        if len > MAX_FILE_BYTES {
            return Err("JSONL file exceeds size limit".into());
        }
        let same = self.id == Some(id);
        if !full && same && len == self.len && self.modified_time == Some(modified_time) {
            return Ok(None);
        }
        let append = !full
            && same
            && len > self.len
            && self.terminated
            && ends_with_newline(&mut file, self.len).map_err(|e| e.to_string())?;
        let start = if append { self.len } else { 0 };
        let previous_records = if append { self.records } else { 0 };
        let terminated = ends_with_newline(&mut file, len).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        let entries = match read_records(validate, start, &mut file, len - start, terminated, previous_records) {
            Err(_) if append => return self.read_changes(path, true, validate),
            result => result.map_err(|e| format!("JSONL file {}: {e}", path.display()))?,
        };
        let records = previous_records + entries.len();
        if same && records == 0 && self.records != 0 {
            return Err("JSONL file cleared in place; restore or atomically replace it".into());
        }
        *self = Self {
            published: self.published,
            id: Some(id),
            modified_time: Some(modified_time),
            len,
            records,
            terminated,
        };
        Ok(Some(Update {
            replace: !append,
            entries,
        }))
    }
    // Caller holds the sidecar lock and refreshed this cursor under that lock.
    pub(crate) fn append<T: Serialize>(&self, path: &Path, value: &T) -> Result<(), InsertError> {
        let mut line = encode(value).map_err(InsertError::Rejected)?;
        if self.len != 0 && !self.terminated {
            line.insert(0, b'\n');
        }
        if self.records >= MAX_ENTRIES || self.len + line.len() as u64 > MAX_FILE_BYTES {
            return Err(InsertError::Rejected("JSONL capacity exceeded".into()));
        }
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .map_err(|e| InsertError::Rejected(e.to_string()))?;
        file.write_all(&line)
            .and_then(|()| file.sync_all())
            .map_err(|e| InsertError::Unconfirmed(e.to_string()))
    }
}
pub(crate) fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    serde_jsonlines::JsonLinesWriter::new(&mut line)
        .write(value)
        .map_err(|e| e.to_string())?;
    if line.len() > MAX_LINE_BYTES + 1 {
        return Err("JSONL record exceeds size limit".into());
    }
    Ok(line)
}

/// Zero-based coordinates in the current file; length includes any line ending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordPosition {
    pub line_index: usize,
    pub byte_offset: u64,
    pub byte_length: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonlEntry<T> {
    pub value: T,
    pub metadata: RecordPosition,
}

#[derive(Debug)]
pub enum InsertError {
    Rejected(String),
    /// Some or all bytes may have reached disk. Reconcile before retrying.
    Unconfirmed(String),
}

impl std::fmt::Display for InsertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected(e) => write!(f, "insert rejected: {e}"),
            Self::Unconfirmed(e) => write!(f, "insert not confirmed: {e}"),
        }
    }
}
impl std::error::Error for InsertError {}

/// Ordered records with a duplicate-preserving secondary index.
pub struct Snapshot<I, T> {
    entries: Vec<JsonlEntry<T>>,
    by_key: HashMap<I, Vec<usize>>,
}
impl<I, T> Default for Snapshot<I, T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            by_key: HashMap::new(),
        }
    }
}
impl<I: Eq + Hash, T> Snapshot<I, T> {
    pub fn entries(&self) -> &[JsonlEntry<T>] {
        &self.entries
    }
    pub fn matching(&self, key: &I) -> impl DoubleEndedIterator<Item = &JsonlEntry<T>> {
        self.by_key.get(key).into_iter().flatten().map(|&n| &self.entries[n])
    }
    pub(crate) fn extend(&mut self, entries: Vec<JsonlEntry<T>>, key: fn(&T) -> I) {
        for entry in entries {
            self.by_key
                .entry(key(&entry.value))
                .or_default()
                .push(self.entries.len());
            self.entries.push(entry);
        }
    }
}

type Validator<T> = fn(&mut T) -> Result<(), &'static str>;
// Previous snapshot, incoming records, replacement (rather than append), initial load.
type Observer<I, T> = fn(&Snapshot<I, T>, &[JsonlEntry<T>], bool, bool);
struct Inner<I, T> {
    path: PathBuf,
    key: fn(&T) -> I,
    validate: Validator<T>,
    observe: Observer<I, T>,
    cursor: Mutex<Cursor>,
    state: RwLock<(Snapshot<I, T>, Option<String>)>,
}
impl<I: Eq + Hash, T: DeserializeOwned> Inner<I, T> {
    fn refresh(&self, cursor: &mut Cursor, force: bool) -> Result<(), String> {
        let full = force || self.state.read().1.is_some();
        let startup = !cursor.published;
        match cursor.read_changes(&self.path, full, self.validate) {
            Ok(Some(update)) => {
                cursor.published = true;
                (self.observe)(&self.state.read().0, &update.entries, update.replace, startup);
                if update.replace {
                    let mut next = Snapshot::default();
                    next.extend(update.entries, self.key);
                    let previous = std::mem::replace(&mut *self.state.write(), (next, None));
                    drop(previous);
                } else {
                    let mut state = self.state.write();
                    state.0.extend(update.entries, self.key);
                    state.1 = None;
                }
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(e) => {
                let mut state = self.state.write();
                if state.1.as_ref() != Some(&e) {
                    log::error!("Cannot load {}: {e}", self.path.display());
                }
                state.1 = Some(e.clone());
                Err(e)
            }
        }
    }
}

pub(crate) fn watch_file(
    path: &Path,
    wake: mpsc::SyncSender<()>,
    failed: Arc<std::sync::atomic::AtomicBool>,
    file_event: Option<Arc<std::sync::atomic::AtomicBool>>,
) -> notify::Result<notify::RecommendedWatcher> {
    use notify::Watcher;
    use std::sync::atomic::Ordering;
    let parent = path.parent().expect("absolute file path");
    fs::create_dir_all(parent)?;
    let target = path.to_owned();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        match event {
            Ok(e) if !e.need_rescan() => {
                if matches!(e.kind, notify::EventKind::Access(_)) || !e.paths.contains(&target) {
                    return;
                }
            }
            _ => failed.store(true, Ordering::Release),
        }
        if let Some(flag) = &file_event {
            flag.store(true, Ordering::Release);
        }
        let _ = wake.try_send(());
    })?;
    watcher.watch(parent, notify::RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

pub struct JsonlCollection<I, T> {
    inner: Arc<Inner<I, T>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    wake: mpsc::SyncSender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Send + Sync + 'static> JsonlCollection<I, T> {
    pub fn open(path: impl AsRef<Path>, key: fn(&T) -> I) -> Result<Self, String> {
        Self::start(path, key, Duration::from_secs(300), |_| Ok(()), |_, _, _, _| {}, true)
    }
    pub fn open_with_interval(path: impl AsRef<Path>, key: fn(&T) -> I, interval: Duration) -> Result<Self, String> {
        Self::start(path, key, interval, |_| Ok(()), |_, _, _, _| {}, true)
    }
    /// Watches even an initially malformed file. Queries return the load error until repair.
    pub(crate) fn start(
        path: impl AsRef<Path>,
        key: fn(&T) -> I,
        interval: Duration,
        validate: Validator<T>,
        observe: Observer<I, T>,
        wait: bool,
    ) -> Result<Self, String> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        if path.file_name().is_none() || interval.is_zero() {
            return Err("expected a filename and positive refresh interval".into());
        }
        let (wake, rx) = mpsc::sync_channel(1);
        let tx = wake.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let inner = Arc::new(Inner {
            path,
            key,
            validate,
            observe,
            cursor: Mutex::new(Cursor::default()),
            state: RwLock::new((Snapshot::default(), Some("loading".into()))),
        });
        let shared = inner.clone();
        let rescan = Arc::new(AtomicBool::new(false));
        let reset = rescan.clone();
        let target = inner.path.clone();
        let watch = move || watch_file(&target, tx.clone(), rescan.clone(), None);
        let (ready, initial) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("jsonl-watch".into())
            .spawn(move || {
                let mut watcher = watch().ok();
                let _ = shared.refresh(&mut shared.cursor.lock(), false);
                let _ = ready.send(());
                while !done.load(Ordering::Acquire) {
                    let _ = rx.recv_timeout(interval);
                    if done.load(Ordering::Acquire) {
                        break;
                    }
                    let force = reset.swap(false, Ordering::AcqRel);
                    if force || watcher.is_none() {
                        watcher = watch().ok();
                    }
                    let _ = shared.refresh(&mut shared.cursor.lock(), force);
                }
            })
            .map_err(|e| e.to_string())?;
        if wait {
            initial.recv().map_err(|e| e.to_string())?;
        }
        Ok(Self {
            inner,
            stop,
            wake,
            worker: Some(worker),
        })
    }
    /// Run related lookups against the same validated snapshot without filesystem I/O.
    pub fn read<R>(&self, f: impl FnOnce(&Snapshot<I, T>) -> R) -> Result<R, String> {
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            return Err("JSONL watcher stopped".into());
        }
        let state = self.inner.state.read();
        match &state.1 {
            Some(e) => Err(e.clone()),
            None => Ok(f(&state.0)),
        }
    }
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
        let mut cursor = self.inner.cursor.lock();
        self.inner.refresh(&mut cursor, false).map_err(InsertError::Rejected)?;
        let result = cursor.append(&self.inner.path, &value);
        let loaded = self.inner.refresh(&mut cursor, false);
        drop(guard);
        result?;
        loaded.map_err(InsertError::Unconfirmed)?;
        self.inner
            .state
            .read()
            .0
            .entries
            .last()
            .map(|e| e.metadata)
            .ok_or_else(|| InsertError::Unconfirmed("record missing after append".into()))
    }
    pub fn get_by_line(&self, n: usize) -> Result<Option<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.entries.get(n).cloned())
    }
    pub fn get_one(&self, k: &I) -> Result<Option<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.get_one_where(k, |_| true)
    }
    pub fn get_all(&self, k: &I) -> Result<Vec<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.get_all_where(k, |_| true)
    }
    pub fn get_one_where(
        &self,
        k: &I,
        mut p: impl FnMut(&JsonlEntry<T>) -> bool,
    ) -> Result<Option<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.matching(k).rfind(|e| p(e)).cloned())
    }
    pub fn get_all_where(&self, k: &I, mut p: impl FnMut(&JsonlEntry<T>) -> bool) -> Result<Vec<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.matching(k).filter(|e| p(e)).cloned().collect())
    }
    pub fn find(&self, mut p: impl FnMut(&JsonlEntry<T>) -> bool) -> Result<Option<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.entries.iter().rfind(|e| p(e)).cloned())
    }
    pub fn filter(&self, mut p: impl FnMut(&JsonlEntry<T>) -> bool) -> Result<Vec<JsonlEntry<T>>, String>
    where
        T: Clone,
    {
        self.read(|s| s.entries.iter().filter(|e| p(e)).cloned().collect())
    }
}
impl<I, T> Drop for JsonlCollection<I, T> {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = self.wake.try_send(());
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_keys_keep_order_and_actual_file_positions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records");
        fs::write(&path, b" 1\r\n2\n3").unwrap();
        let c = JsonlCollection::open(&path, |n: &u32| n % 2).unwrap();
        assert_eq!(c.get_one(&1).unwrap().unwrap().value, 3);
        assert_eq!(
            c.get_by_line(0).unwrap().unwrap().metadata,
            RecordPosition {
                line_index: 0,
                byte_offset: 0,
                byte_length: 4
            }
        );
        assert_eq!(c.get_by_line(2).unwrap().unwrap().metadata.byte_length, 1);
        assert_eq!(
            c.insert(5).unwrap(),
            RecordPosition {
                line_index: 3,
                byte_offset: 8,
                byte_length: 2
            }
        );
        assert_eq!(c.get_by_line(2).unwrap().unwrap().metadata.byte_length, 2);
        assert_eq!(c.get_one_where(&1, |e| e.value < 5).unwrap().unwrap().value, 3);
        assert_eq!(
            c.get_all(&1).unwrap().iter().map(|e| e.value).collect::<Vec<_>>(),
            [1, 3, 5]
        );
        assert_eq!(c.get_all_where(&1, |e| e.value > 1).unwrap().len(), 2);
        assert_eq!(c.find(|e| e.value < 5).unwrap().unwrap().value, 3);
        assert_eq!(
            c.filter(|e| e.value < 5)
                .unwrap()
                .iter()
                .map(|e| e.value)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
    }
    #[test]
    fn replacement_invalidates_old_positions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records");
        fs::write(&path, "12\n34\n").unwrap();
        let c = JsonlCollection::open(&path, |n: &u32| *n).unwrap();
        let mut new = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        new.write_all(b"5\n").unwrap();
        new.persist(&path).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while c.get_one(&5).unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(c.get_by_line(1).unwrap().is_none());
        assert!(c.get_one(&12).unwrap().is_none());
        assert_eq!(c.get_by_line(0).unwrap().unwrap().metadata.byte_length, 2);
    }
    #[test]
    fn competing_collections_append_distinct_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records");
        let open = || JsonlCollection::open(&path, |v: &u32| *v).unwrap();
        let a = open();
        let b = open();
        let (x, y) = thread::scope(|s| {
            let x = s.spawn(|| a.insert(1).unwrap());
            (b.insert(2).unwrap(), x.join().unwrap())
        });
        assert_ne!(x.line_index, y.line_index);
        assert_eq!(open().filter(|_| true).unwrap().len(), 2);
    }
}
