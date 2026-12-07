use super::{pending::Pass, Inner};
use crate::unchained::features::tokio_runtime::TOKIO_RUNTIME;
use serde::de::DeserializeOwned;
use std::{
    fs,
    hash::Hash,
    path::Path,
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

pub(super) fn start<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Send + Sync + 'static>(
    shared: Arc<Inner<I, T>>,
    interval: Duration,
    wait: bool,
) -> Result<WatchTask, String> {
    let (ready, initial) = mpsc::channel();
    let (done, exited) = mpsc::channel();
    let worker = WorkerExit { shared, _done: done };
    let task = TOKIO_RUNTIME.spawn(async move {
        let worker = worker;
        let shared = &worker.shared;
        let wake = shared.wake.clone();
        let rescan = Arc::new(AtomicBool::new(false));
        let file_event = Arc::new(AtomicBool::new(false));
        let mut watcher = None;
        let mut ready = Some(ready);
        loop {
            let pass = block_in_place(|| {
                file_event.store(false, Ordering::Release);
                let force = rescan.swap(false, Ordering::AcqRel);
                if force || watcher.is_none() {
                    watcher = watch_file(&shared.path, wake.clone(), rescan.clone(), file_event.clone()).ok();
                }
                let mut file = shared.file.lock();
                shared.sync_pass(&mut file, force)
            });
            if let Some(tx) = ready.take() {
                let _ = tx.send(());
            }
            match pass {
                Pass::More => tokio::task::yield_now().await,
                Pass::LoadFailed => {
                    let _ = tokio::time::timeout(interval, async {
                        while !file_event.load(Ordering::Acquire) {
                            wake.notified().await;
                        }
                    })
                    .await;
                }
                Pass::Busy | Pass::Idle => {
                    let delay = if matches!(pass, Pass::Busy) {
                        Duration::from_millis(100)
                    } else {
                        interval
                    };
                    let _ = tokio::time::timeout(delay, wake.notified()).await;
                }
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

struct WorkerExit<I, T> {
    shared: Arc<Inner<I, T>>,
    _done: mpsc::Sender<()>,
}

impl<I, T> Drop for WorkerExit<I, T> {
    fn drop(&mut self) {
        let mut progress = self.shared.progress.lock();
        progress.stopped = true;
        let pending = std::mem::take(&mut progress.pending);
        drop(progress);
        self.shared.updated.notify_all();
        drop(pending);
    }
}

fn watch_file(
    path: &Path,
    wake: Arc<Notify>,
    failed: Arc<AtomicBool>,
    file_event: Arc<AtomicBool>,
) -> notify::Result<notify::RecommendedWatcher> {
    use notify::Watcher;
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
        file_event.store(true, Ordering::Release);
        wake.notify_one();
    })?;
    watcher.watch(parent, notify::RecursiveMode::NonRecursive)?;
    Ok(watcher)
}
