//! Shared host-local account and IP bans. Game-thread calls perform no filesystem I/O.
use crate::unchained::tools::jsonl_collection::{self as jsonl, JsonlEntry, Snapshot};
mod model;
#[cfg_attr(
    not(feature = "cli_commands"),
    allow(dead_code, reason = "Shared console report renderers")
)]
mod render;
#[cfg(test)]
mod tests;

use chrono::{DateTime, Utc};
pub(crate) use model::{Ban, BanKey, BanType, Identity};
use model::{Change, ForcedExpiration};
#[cfg(feature = "cli_commands")]
pub(crate) use render::{details, history, summary};

use parking_lot::{Condvar, Mutex};
use std::{
    collections::HashSet,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

const MAX_PENDING: usize = 1024;
const RETRY_INTERVAL: Duration = Duration::from_millis(100);

pub const NAME: &str = "ban-list.jsonl";
fn log_ban_changes(old: &Snapshot<BanKey, Ban>, incoming: &[JsonlEntry<Ban>], replace: bool, startup: bool) {
    let bans = incoming.iter().map(|entry| &entry.value);
    if startup {
        let players = unique_player_count(bans);
        sinfo!("Loaded {} ban records for {players} unique players", incoming.len());
    } else if replace {
        old.additions(bans, Ban::record_id).for_each(log_added);
    } else {
        bans.for_each(log_added);
    }
}

fn unique_player_count<'a>(bans: impl Iterator<Item = &'a Ban>) -> usize {
    let mut accounts = HashSet::new();
    let mut addresses = HashSet::new();
    for ban in bans {
        if let Some(id) = ban.offender.playfab_id.as_deref() {
            accounts.insert(id);
        } else if let Some(ip) = ban.offender.ip_address {
            addresses.insert(ip.to_canonical());
        }
    }
    accounts.len() + addresses.len()
}

fn log_added(ban: &Ban) {
    sinfo!("{}", render::ban_added(ban));
}

type Bans = Snapshot<BanKey, Ban>;
#[derive(Default)]
struct State {
    pending: std::collections::VecDeque<Change>,
    write_error: Option<String>,
    error: Option<String>,
}

impl State {
    fn denial_message(
        &self,
        bans: &Bans,
        account: Option<&str>,
        ip: IpAddr,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let account = account.map(BanKey::playfab).transpose()?;
        Ok(account
            .into_iter()
            .chain(std::iter::once(BanKey::ip(ip)))
            .find_map(|key| {
                bans.matching(&key)
                    .map(|e| &e.value)
                    // Queued bans apply immediately; unbans take effect once saved.
                    .chain(self.pending.iter().filter_map(|change| match change {
                        Change::Ban(ban) if ban.key().as_ref() == Some(&key) && !contains(bans, ban) => Some(ban),
                        _ => None,
                    }))
                    .filter(|ban| key.enforces(ban.ban_type) && ban.is_active(now))
                    .max_by_key(|ban| ban.time_of_ban)
                    .map(|ban| render::denial_message(ban.reason.as_deref()))
            }))
    }
}
fn contains(bans: &Bans, ban: &Ban) -> bool {
    bans.matching(&ban.key().expect("validated ban"))
        .any(|e| e.value.record_id() == ban.record_id())
}
type Records = jsonl::CollectionData<BanKey, Ban>;
pub struct BanStore {
    records: Arc<Records>,
    state: Arc<Mutex<State>>,
    updated: Arc<Condvar>,
    worker: jsonl::WatchTask,
    wake: Arc<tokio::sync::Notify>,
}

enum Next {
    Idle,
    MoreWork,
    LockBusy,
    LoadFailed,
}

fn insert_ban(path: &Path, records: &Records, ban: Ban) -> Result<jsonl::WriteStatus, String> {
    use jsonl::{InsertError, RotateError, WriteStatus};
    records.try_write(|writer|{
        if records.read(|s|contains(s,&ban))?{return Ok(WriteStatus::Done);}
        loop {
            let limit=match writer.insert(ban.clone()) {
                Ok(_)=>return Ok(WriteStatus::Done),
                Err(e @ (InsertError::MaxEntriesExceeded|InsertError::MaxFileBytesExceeded))=>e,
                Err(e)=>return Err(e.to_string()),
            };
            // Do not evict bans for an insert that cannot fit in an empty list.
            if records.options.max_entries==0 || records.options.encode(&ban).map_err(|e|e.to_string())?.len() as u64>records.options.max_file_bytes{return Err(limit.to_string());}
            let archive=path.with_extension("archive.jsonl");let now=Utc::now();
            let moved=writer.rotate(&archive,|entry|entry.value.effective_expiration().is_some_and(|end|end<=now)).and_then(|expired|{
                if expired!=0{return Ok(expired);}
                let moved=writer.rotate(&archive,|entry|entry.metadata.line_index<1000)?;
                if moved>0{log::warn!("Archived the first {moved} ban records to {} to make room; these records are no longer enforced",archive.display());}
                Ok(moved)
            });
            match moved {Ok(0)=>return Err(limit.to_string()),Ok(_)=>continue,Err(RotateError::Rejected(e)) if e.kind()==std::io::ErrorKind::WouldBlock=>return Ok(WriteStatus::Busy),Err(e)=>return Err(e.to_string())}
        }
    })
}

fn sync_pass(path: &Path, state: &Mutex<State>, records: &Records, full: bool) -> Result<Next, String> {
    records.reload(full)?;
    let Some(change) = state.lock().pending.front().cloned() else {
        return Ok(Next::Idle);
    };
    let saved = match change {
        Change::Ban(ban) => insert_ban(path, records, ban),
        Change::Unban { key, forced_expiration } => records.try_update(&key, |ban| {
            let mut ban = ban.clone();
            ban.expire_if_matching(&key, &forced_expiration).then_some(ban)
        }),
    };
    match saved {
        Ok(jsonl::WriteStatus::Busy) => return Ok(Next::LockBusy),
        Ok(jsonl::WriteStatus::LoadFailed(error)) => return Err(error),
        _ => (),
    }
    let loaded = records.read(|_| ());
    let write_error = saved
        .err()
        .map(|e| format!("Ban-list write not confirmed for {}: {e}", path.display()));
    if let Some(message) = &write_error {
        log::error!("{message}");
    }
    let mut state = state.lock();
    state.pending.pop_front();
    if let Some(error) = write_error {
        state.write_error = Some(error);
    }
    loaded?;
    Ok(if state.pending.is_empty() {
        Next::Idle
    } else {
        Next::MoreWork
    })
}

async fn wait(next: Next, wake: &tokio::sync::Notify, file_event: &AtomicBool, interval: Duration) {
    match next {
        Next::MoreWork => tokio::task::yield_now().await,
        Next::LockBusy => {
            let _ = tokio::time::timeout(RETRY_INTERVAL, wake.notified()).await;
        }
        Next::Idle => {
            let _ = tokio::time::timeout(interval, wake.notified()).await;
        }
        Next::LoadFailed => {
            // Only a file event or the fallback timer can repair a bad snapshot.
            let _ = tokio::time::timeout(interval, async {
                while !file_event.load(Ordering::Acquire) {
                    wake.notified().await;
                }
            })
            .await;
        }
    }
}

pub(crate) fn open(path: PathBuf, check_interval: Duration) -> Result<BanStore, String> {
    open_with_options(
        path,
        jsonl::CollectionOptions {
            check_interval,
            ..Default::default()
        },
    )
}

fn open_with_options(path: PathBuf, options: jsonl::CollectionOptions) -> Result<BanStore, String> {
    let check_interval = options.check_interval;
    if path.file_name().is_none() {
        return Err("Ban-list path requires a filename".into());
    }
    let path = std::path::absolute(path).map_err(|err| err.to_string())?;
    let state = Arc::new(Mutex::new(State {
        error: Some("Ban list is loading".into()),
        ..State::default()
    }));
    let updated = Arc::new(Condvar::new());
    let worker_state = state.clone();
    let worker_updated = updated.clone();
    let wake = Arc::new(tokio::sync::Notify::new());
    let watcher_wake = wake.clone();
    let records = Arc::new(Records::new(
        path.clone(),
        Ban::indexes,
        Ban::normalize,
        log_ban_changes,
        options,
    ));
    let worker_records = records.clone();
    let worker = jsonl::WatchTask::spawn(async move {
        let mut watcher = None;
        let failed = Arc::new(AtomicBool::new(false));
        let file_event = Arc::new(AtomicBool::new(false));
        let mut watcher_error = None;
        let mut full = true;
        loop {
            let next = tokio::task::block_in_place(|| {
                file_event.store(false, Ordering::Release);
                if failed.swap(false, Ordering::AcqRel) {
                    watcher = None;
                    full = true;
                }
                if watcher.is_none() {
                    match jsonl::watch_file(&path, watcher_wake.clone(), failed.clone(), Some(file_event.clone())) {
                        Ok(w) => {
                            watcher = Some(w);
                            watcher_error = None;
                        }
                        Err(e) => {
                            let message = e.to_string();
                            if watcher_error.as_ref() != Some(&message) {
                                log::warn!("Cannot watch {}: {message}; using timestamp checks", path.display());
                            }
                            watcher_error = Some(message);
                        }
                    }
                }
                let pass = sync_pass(&path, &worker_state, &worker_records, std::mem::take(&mut full));
                let (next, error) = match pass {
                    Ok(next) => (next, None),
                    Err(error) => {
                        full = true;
                        (Next::LoadFailed, Some(error))
                    }
                };
                let previous = std::mem::replace(&mut worker_state.lock().error, error.clone());
                worker_updated.notify_all();
                if previous != error {
                    if let Some(error) = error {
                        log::error!("Cannot load {}: {error}", path.display());
                    }
                }
                next
            });
            wait(next, &watcher_wake, &file_event, check_interval).await;
        }
    });
    Ok(BanStore {
        records,
        state,
        updated,
        worker,
        wake,
    })
}

impl BanStore {
    fn queue(&self, change: Change) -> Result<(), String> {
        let mut state = self.state.lock();
        if state.pending.len() >= MAX_PENDING {
            return Err("Ban-list write queue is full".into());
        }
        if state.pending.is_empty() {
            state.write_error = None;
        }
        state.pending.push_back(change);
        self.wake.notify_one();
        Ok(())
    }

    pub fn ban(&self, mut ban: Ban) -> Result<(), String> {
        ban.normalize()?;
        self.records
            .check_line_size(&ban)
            .inspect_err(|e| log::error!("Cannot insert ban: {e}"))
            .map_err(|e| e.to_string())?;
        self.queue(Change::Ban(ban))
    }

    pub fn unban_key(&self, key: BanKey, expired_by: Identity, reason: Option<String>) -> Result<(), String> {
        let mut forced_expiration = ForcedExpiration {
            expired_by,
            date: Utc::now(),
            reason,
        };
        forced_expiration.normalize()?;
        self.queue(Change::Unban { key, forced_expiration })
    }

    #[cfg(any(feature = "cli_commands", test))]
    pub fn snapshot(&self) -> Result<Vec<Ban>, String> {
        self.records
            .read(|s| s.entries().iter().map(|e| e.value.clone()).collect())
    }

    pub fn flush(&self, timeout: Duration) -> Result<(), String> {
        let mut state = self.state.lock();
        let wait = self.updated.wait_while_for(
            &mut state,
            |state| !state.pending.is_empty() || state.error.is_some(),
            timeout,
        );
        if let Some(error) = &state.write_error {
            return Err(error.clone());
        }
        if wait.timed_out() {
            return Err(state.error.clone().unwrap_or_else(|| "Ban-list flush timed out".into()));
        }
        Ok(())
    }
}

/// `ip` must be the server-observed peer address, never a travel option or claimed ID.
pub(super) fn denial_message(
    store: &BanStore,
    playfab_id: Option<&str>,
    ip: IpAddr,
    now: DateTime<Utc>,
) -> Result<Option<String>, String> {
    if store.worker.stopped() {
        return Err("Ban-list worker stopped".into());
    }
    store
        .records
        .read(|snapshot| store.state.lock().denial_message(snapshot, playfab_id, ip, now))?
}

impl Drop for BanStore {
    fn drop(&mut self) {
        // Give queued writes a bounded chance to acquire the shared file lock.
        if !self.state.lock().pending.is_empty() {
            if let Err(error) = self.flush(Duration::from_secs(3)) {
                log::error!("Ban-list shutdown with unsaved changes: {error}");
            }
        }
    }
}
