//! A shared JSON document. Reads use an immutable snapshot; edits always start
//! from disk under a sibling `.lock` file and commit by atomic replacement.
//! Writers must share the lock and a filesystem that supports atomic rename.
//!
//! ```no_run
//! use UnchainedPlugin::unchained::tools::json_file::{JsonFile, JsonFileOptions};
//! let mut options = JsonFileOptions::<Vec<String>>::default();
//! options.max_bytes = 8 * 1024 * 1024;
//! let names = JsonFile::open_with_options("names.json", options)?;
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
    /// Maximum input and serialized output size, including the trailing newline. Default: 64 MiB.
    pub max_bytes: u64,
    /// Recheck even when no filesystem event arrives. Default: 300 seconds.
    pub check_interval: Duration,
    decode: fn(&[u8]) -> Result<Decoded<T>, String>,
}

/// A decoded document and its storage format status.
pub struct Decoded<T> {
    pub value: T,
    /// Rewrite legacy input in the current format during synchronization.
    pub needs_migration: bool,
}

impl<T: DeserializeOwned> Default for JsonFileOptions<T> {
    fn default() -> Self {
        Self::new(|bytes| {
            Ok(Decoded {
                value: serde_json::from_slice(bytes).map_err(|e| e.to_string())?,
                needs_migration: false,
            })
        })
    }
}

impl<T: Default> JsonFileOptions<T> {
    /// Read once without creating, migrating or watching the file.
    pub fn read(&self, path: impl AsRef<Path>) -> Result<T, String> {
        Ok(self.load(path.as_ref())?.value)
    }

    fn load(&self, path: &Path) -> Result<Decoded<T>, String> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Decoded {
                    value: T::default(),
                    needs_migration: true,
                });
            }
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
    /// Use a custom decoder to validate or migrate documents.
    pub fn new(decode: fn(&[u8]) -> Result<Decoded<T>, String>) -> Self {
        Self {
            max_bytes: 64 * 1024 * 1024,
            check_interval: file_sync::DEFAULT_CHECK_INTERVAL,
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

impl<T: Default + PartialEq + Serialize + Send + Sync + 'static> JsonFile<T> {
    /// Create missing documents from `T::default()` and watch for external changes.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String>
    where
        T: DeserializeOwned,
    {
        Self::open_with_options(path, JsonFileOptions::default())
    }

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
        let watch = file_sync::watch(path, Default::default(), true, move |_| document.refresh())?;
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
        doc.publish(Ok(value));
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

    fn refresh(&self) -> Duration {
        let _guard = self.io.lock();
        let result = self.options.load(&self.path).and_then(|current| {
            if !current.needs_migration {
                return Ok(current.value);
            }
            // Only writers need the sidecar. Recheck in case another host migrated first.
            let _lock = self.lock()?;
            let decoded = self.options.load(&self.path)?;
            if decoded.needs_migration {
                self.write(&decoded.value)?;
            }
            Ok(decoded.value)
        });
        self.publish(result);
        self.options.check_interval
    }

    // The I/O mutex serializes publishers. Keep the same Arc on unchanged
    // reloads so the game thread can detect changes by pointer identity.
    fn publish(&self, next: Result<T, String>) {
        if self.current.read().as_deref() == next.as_ref() {
            return;
        }
        if let Err(error) = &next {
            swarn!("Cannot load {}: {error}", self.path.display());
        }
        *self.current.write() = next.map(Arc::new);
    }

    fn write(&self, value: &T) -> Result<(), String> {
        let mut bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        self.options.check_size(&bytes)?;
        // Do not publish a value that another reader would reject or interpret differently.
        let stored = (self.options.decode)(&bytes)?;
        if stored.needs_migration || stored.value != *value {
            return Err("JSON value did not round-trip".into());
        }
        let original = fs::metadata(&self.path).ok();
        file_sync::replace(&self.path, original.as_ref(), |temp| temp.write_all(&bytes)).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests;
