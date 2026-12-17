//! A shared JSON document. Reads use an immutable snapshot; edits always start
//! from disk under a sibling `.lock` file and commit by atomic replacement.
//! Writers must share the lock and a filesystem that supports atomic rename.
//!
//! ```no_run
//! use UnchainedPlugin::unchained::tools::json_file::JsonFile;
//! let names = JsonFile::<Vec<String>>::open("names.json")?;
//! names.edit(|names| {
//!     names.push("alice".into());
//!     Ok(())
//! })?;
//! let current = names.snapshot()?;
//! # Ok::<(), String>(())
//! ```
use super::file_sync;
use parking_lot::{Mutex, RwLock};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

/// A watched document. Drop it to stop synchronization.
pub struct JsonFile<T> {
    inner: Arc<Document<T>>,
    _watch: file_sync::WatchTask,
}

/// Limits and decoding policy for one document.
pub struct JsonFileOptions<T> {
    /// Maximum input and serialized output size, including the trailing newline. Default: 1 MiB.
    pub max_bytes: u64,
    /// Recheck even when no filesystem event arrives. Default: 30 seconds.
    pub check_interval: Duration,
    decode: fn(&[u8]) -> Result<(T, bool), String>,
}

impl<T: DeserializeOwned> Default for JsonFileOptions<T> {
    fn default() -> Self {
        Self::new(|bytes| {
            serde_json::from_slice(bytes)
                .map(|value| (value, false))
                .map_err(|e| e.to_string())
        })
    }
}

impl<T: Default> JsonFileOptions<T> {
    /// Read once without creating, migrating or watching the file.
    pub fn read(&self, path: impl AsRef<Path>) -> Result<T, String> {
        self.load(path.as_ref()).map(|(value, _)| value)
    }

    fn load(&self, path: &Path) -> Result<(T, bool), String> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((T::default(), true)),
            Err(e) => return Err(e.to_string()),
        };
        let mut bytes = Vec::new();
        file.take(self.max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        self.check_size(&bytes)?;
        (self.decode)(&bytes)
    }
}

impl<T> JsonFileOptions<T> {
    /// The decoder returns the value and whether it needs migration to the current format.
    pub fn new(decode: fn(&[u8]) -> Result<(T, bool), String>) -> Self {
        Self {
            max_bytes: 1024 * 1024,
            check_interval: Duration::from_secs(30),
            decode,
        }
    }

    fn check_size(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() as u64 > self.max_bytes {
            return Err("JSON file exceeds size limit".into());
        }
        Ok(())
    }
}

impl<T: Default + PartialEq + Serialize + DeserializeOwned + Send + Sync + 'static> JsonFile<T> {
    /// Create missing documents from `T::default()` and watch for external changes.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::open_with_options(path, JsonFileOptions::default())
    }
}

impl<T: Default + PartialEq + Serialize + Send + Sync + 'static> JsonFile<T> {
    /// Wait for the first load attempt. Invalid documents remain watched for recovery.
    pub fn open_with_options(path: impl AsRef<Path>, options: JsonFileOptions<T>) -> Result<Self, String> {
        let path = std::path::absolute(path).map_err(|e| e.to_string())?;
        if path.file_name().is_none_or(file_sync::has_lock_suffix) || options.check_interval.is_zero() {
            return Err("Expected a non-lock filename and positive refresh interval".into());
        }
        let inner = Arc::new(Document {
            path: path.clone(),
            options,
            io: Mutex::new(()),
            current: RwLock::new(Err("Loading JSON file".into())),
        });
        let document = inner.clone();
        let watch = file_sync::watch(path, Default::default(), true, move |_| {
            document.refresh();
            document.options.check_interval
        })?;
        Ok(Self { inner, _watch: watch })
    }

    /// No disk I/O. A failed reload returns an error instead of stale data.
    pub fn snapshot(&self) -> Result<Arc<T>, String> {
        self.inner.current.read().clone()
    }

    /// Synchronous read-modify-write. Check any preconditions inside `change`.
    /// Do not reenter `edit` from the callback.
    pub fn edit(&self, change: impl FnOnce(&mut T) -> Result<(), String>) -> Result<(), String> {
        let doc = &self.inner;
        let _guard = doc.io.lock();
        let _lock = doc.lock()?;
        let mut value = doc
            .options
            .read(&doc.path)
            .inspect_err(|error| doc.publish(Err(error.clone())))?;
        change(&mut value)?;
        doc.write(&value)?;
        doc.publish(Ok(Arc::new(value)));
        Ok(())
    }
}

struct Document<T> {
    path: PathBuf,
    options: JsonFileOptions<T>,
    io: Mutex<()>,
    current: RwLock<Result<Arc<T>, String>>,
}

impl<T: Default + PartialEq + Serialize> Document<T> {
    fn lock(&self) -> Result<File, String> {
        let lock = file_sync::open_lock(&self.path).map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(format!("Cannot lock {}: {e}", self.path.display())),
            }
        }
    }

    fn refresh(&self) {
        let _guard = self.io.lock();
        let result = self.lock().and_then(|_lock| {
            let (value, migrate) = self.options.load(&self.path)?;
            if migrate {
                self.write(&value)?;
            }
            Ok(Arc::new(value))
        });
        self.publish(result);
    }

    fn publish(&self, next: Result<Arc<T>, String>) {
        let mut current = self.current.write();
        if *current != next {
            if let Err(error) = &next {
                swarn!("Cannot load {}: {error}", self.path.display());
            }
            *current = next;
        }
    }

    fn write(&self, value: &T) -> Result<(), String> {
        let mut bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        self.options.check_size(&bytes)?;
        // Do not publish a value that another reader would reject or interpret differently.
        let (stored, migrate) = (self.options.decode)(&bytes)?;
        if migrate || stored != *value {
            return Err("JSON value did not round-trip".into());
        }
        let parent = self.path.parent().expect("absolute file path");
        let original = fs::metadata(&self.path).ok();
        let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        temp.write_all(&bytes)
            .and_then(|_| file_sync::sync_replacement(temp.as_file(), original.as_ref()))
            .map_err(|e| e.to_string())?;
        temp.persist(&self.path).map_err(|e| e.to_string())?;
        file_sync::sync_parent(parent).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests;
