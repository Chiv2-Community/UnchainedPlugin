//! Task-owned MOTD broadcasts, active only during a live server match.

use super::{native_chat::queue_broadcast, tokio_runtime::TOKIO_RUNTIME};
use unchained_sdk::Chivalry2::TBL::EChatType::EChatType;
use std::{cell::RefCell, time::Duration};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const BROADCAST_INTERVAL: Duration = Duration::from_secs(30 * 60);

thread_local! {
    static BROADCASTER: RefCell<Option<MotdBroadcaster>> = const { RefCell::new(None) };
}

pub(crate) fn set_match_active(is_active: bool) {
    let args = crate::cli_args();
    let message = args.motd.as_deref().filter(|_| is_active && args.should_broadcast_motd());
    BROADCASTER.with(|slot| update(&mut slot.borrow_mut(), message));
}

struct MotdBroadcaster {
    task: JoinHandle<()>,
    cancellation: CancellationToken,
}

impl Drop for MotdBroadcaster {
    fn drop(&mut self) {
        // Stop the timer and invalidate sends already queued for the game thread.
        self.cancellation.cancel();
    }
}

fn update(slot: &mut Option<MotdBroadcaster>, message: Option<&'static str>) {
    let Some(message) = message else {
        *slot = None;
        return;
    };
    if slot.as_ref().is_some_and(|run| !run.task.is_finished()) {
        return;
    }
    let cancellation = CancellationToken::new();
    let token = cancellation.clone();
    let task = TOKIO_RUNTIME.spawn(async move {
        token.run_until_cancelled(async {
            loop {
                queue_broadcast(message, EChatType::ServerSay, Some(token.clone()));
                tokio::time::sleep(BROADCAST_INTERVAL).await;
            }
        }).await;
    });
    *slot = Some(MotdBroadcaster { task, cancellation });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_start_keeps_one_task() {
        let mut run = None;
        update(&mut run, Some("Welcome"));
        let id = run.as_ref().unwrap().task.id();
        update(&mut run, Some("Welcome"));
        assert_eq!(run.unwrap().task.id(), id);
    }

    #[test]
    fn restart_keeps_previous_run_cancelled() {
        let mut run = None;
        update(&mut run, Some("Welcome"));
        let old_run = run.as_ref().unwrap().cancellation.clone();
        update(&mut run, None);
        assert!(run.is_none());
        update(&mut run, Some("Welcome"));
        assert!(old_run.is_cancelled());
        assert!(!run.unwrap().cancellation.is_cancelled());
    }

    #[test]
    fn cancellation_finishes_the_task_without_aborting_it() {
        let mut run = None;
        update(&mut run, Some("Welcome"));
        let mut broadcaster = run.unwrap();
        broadcaster.cancellation.cancel();
        TOKIO_RUNTIME.block_on(async {
            tokio::time::timeout(Duration::from_secs(1), &mut broadcaster.task)
                .await
                .unwrap()
                .unwrap();
        });
    }

    #[test]
    fn drop_cancels_current_run() {
        let mut run = None;
        update(&mut run, Some("Welcome"));
        let cancellation = run.as_ref().unwrap().cancellation.clone();
        drop(run);
        assert!(cancellation.is_cancelled());
    }
}
