//! Shared file watching, locking and replacement primitives for JSON and JSONL.
use crate::unchained::features::tokio_runtime::TOKIO_RUNTIME;
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};
use tokio::{
    sync::Notify,
    task::{block_in_place, JoinHandle},
};

pub(super) const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(300);

/// Abort an idle wait and drain any synchronous file pass before returning from drop.
pub(crate) struct WatchTask {
    task: JoinHandle<()>,
    done: parking_lot::Mutex<mpsc::Receiver<()>>,
}
impl Drop for WatchTask {
    fn drop(&mut self) {
        self.task.abort();
        let _ = wait_for(self.done.get_mut());
    }
}

/// Run a pass on startup, notification, or timeout. A zero delay requests another pass.
pub(super) fn watch(
    path: PathBuf,
    wake: Arc<Notify>,
    wait: bool,
    pass: impl FnMut(bool) -> Duration + Send + 'static,
) -> Result<WatchTask, String> {
    let (ready, initial) = mpsc::channel();
    let (done, exited) = mpsc::channel();
    let task = TOKIO_RUNTIME.spawn(async move {
        let _done = done;
        let mut pass = pass;
        let rescan = Arc::new(AtomicBool::new(false));
        let mut watcher = None;
        let mut ready = Some(ready);
        loop {
            let delay = block_in_place(|| {
                let force = rescan.swap(false, Ordering::AcqRel);
                if force || watcher.is_none() {
                    watcher = watch_file(&path, wake.clone(), rescan.clone()).ok();
                }
                pass(force)
            });
            if let Some(tx) = ready.take() {
                let _ = tx.send(());
            }
            if delay.is_zero() {
                tokio::task::yield_now().await;
            } else {
                let _ = tokio::time::timeout(delay, wake.notified()).await;
            }
        }
    });
    let task = WatchTask {
        task,
        done: parking_lot::Mutex::new(exited),
    };
    if wait {
        wait_for(&initial).map_err(|e| e.to_string())?;
    }
    Ok(task)
}

pub(super) fn wait_for<T>(receiver: &mpsc::Receiver<T>) -> Result<T, mpsc::RecvError> {
    blocking_wait(|| receiver.recv())
}

/// Synchronous callers may themselves be running on a Tokio worker.
pub(super) fn blocking_wait<T>(wait: impl FnOnce() -> T) -> T {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        block_in_place(wait)
    } else {
        wait()
    }
}

pub(crate) fn has_lock_suffix(filename: &std::ffi::OsStr) -> bool {
    filename
        .as_encoded_bytes()
        .last_chunk::<5>()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".lock"))
}

pub(super) fn try_lock(path: &Path) -> io::Result<File> {
    let lock = open_lock(path)?;
    lock.try_lock()?;
    Ok(lock)
}

pub(super) fn open_lock(path: &Path) -> io::Result<File> {
    // Atomic replacement changes the data file's identity. Keep its lock at a stable path.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_added_extension("lock"))
}

pub(super) fn replace(
    path: &Path,
    original: Option<&fs::Metadata>,
    write: impl FnOnce(&mut tempfile::NamedTempFile) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path.parent().expect("absolute file path");
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    write(&mut temp)?;
    sync_replacement(temp.as_file(), original)?;
    temp.persist(path)?;
    sync_parent(parent)
}

pub(super) fn sync_replacement(output: &File, original: Option<&fs::Metadata>) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(original) = original {
        output.set_permissions(original.permissions())?;
    }
    // Windows Permissions only exposes read-only, which tempfile's persist clears.
    #[cfg(not(unix))]
    let _ = original;
    output.sync_all()
}

pub(super) fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
#[track_caller]
pub(crate) fn eventually(mut check: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !check() {
        assert!(std::time::Instant::now() < deadline, "file change was not observed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn watch_file(path: &Path, wake: Arc<Notify>, failed: Arc<AtomicBool>) -> notify::Result<notify::RecommendedWatcher> {
    use notify::Watcher;
    let parent = path.parent().expect("absolute file path");
    fs::create_dir_all(parent)?;
    let target = path.to_owned();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        match event {
            Ok(e) if !e.need_rescan() => {
                if matches!(e.kind, notify::EventKind::Access(_))
                    || !e
                        .paths
                        .iter()
                        .any(|p| p.as_os_str().eq_ignore_ascii_case(target.as_os_str()))
                {
                    return;
                }
            }
            _ => failed.store(true, Ordering::Release),
        }
        wake.notify_one();
    })?;
    watcher.watch(parent, notify::RecursiveMode::NonRecursive)?;
    Ok(watcher)
}
