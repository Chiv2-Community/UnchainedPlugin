use super::{pending::Pass, Inner};
use crate::unchained::tools::file_sync;
pub(super) use file_sync::{blocking_wait, wait_for, WatchTask};
use serde::de::DeserializeOwned;
use std::{hash::Hash, sync::Arc, time::Duration};

pub(super) fn start<
    K: Eq + Hash + Send + Sync + 'static,
    I: Hash + Eq + Send + Sync + 'static,
    T: DeserializeOwned + Send + Sync + 'static,
>(
    shared: Arc<Inner<K, I, T>>,
    wait: bool,
) -> Result<WatchTask, String> {
    let worker = WorkerExit { shared };
    file_sync::watch(
        worker.shared.path.clone(),
        worker.shared.wake.clone(),
        wait,
        move |force| {
            let shared = &worker.shared;
            let mut file = shared.file.lock();
            match shared.sync_pass(&mut file, force) {
                Pass::More => Duration::ZERO,
                Pass::Busy => Duration::from_millis(100),
                Pass::Idle => shared.options.check_interval,
            }
        },
    )
}

struct WorkerExit<K, I, T> {
    shared: Arc<Inner<K, I, T>>,
}

impl<K, I, T> Drop for WorkerExit<K, I, T> {
    fn drop(&mut self) {
        let mut progress = self.shared.progress.lock();
        progress.stopped = true;
        let pending = std::mem::take(&mut progress.pending);
        drop(progress);
        self.shared.updated.notify_all();
        drop(pending);
    }
}
