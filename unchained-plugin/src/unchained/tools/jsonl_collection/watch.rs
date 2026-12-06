use super::Inner;
use serde::de::DeserializeOwned;
use std::{
    fs,
    hash::Hash,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::Duration,
};
pub(crate) fn watch_file(
    path: &Path,
    wake: mpsc::SyncSender<()>,
    failed: Arc<AtomicBool>,
    file_event: Option<Arc<AtomicBool>>,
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
        if let Some(flag) = &file_event {
            flag.store(true, Ordering::Release);
        }
        let _ = wake.try_send(());
    })?;
    watcher.watch(parent, notify::RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

pub(super) struct Watch {
    stop: Arc<AtomicBool>,
    wake: mpsc::SyncSender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Watch {
    pub(super) fn start<I: Hash + Eq + Send + Sync + 'static, T: DeserializeOwned + Send + Sync + 'static>(
        shared: Arc<Inner<I, T>>,
        interval: Duration,
        wait: bool,
    ) -> Result<Self, String> {
        let (wake, rx) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let tx = wake.clone();
        let rescan = Arc::new(AtomicBool::new(false));
        let reset = rescan.clone();
        let target = shared.path.clone();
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
            stop,
            wake,
            worker: Some(worker),
        })
    }
    pub(super) fn stopped(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.is_finished())
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = self.wake.try_send(());
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
