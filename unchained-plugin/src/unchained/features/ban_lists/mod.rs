//! Shared host-local account and IP bans. Game-thread calls perform no filesystem I/O.
pub mod files;
pub mod model;
pub mod render;

use chrono::{DateTime, Utc};
use files::{Change, Entry};
use model::{Ban, BanKey, ForcedExpiration, Identity};
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
        Arc, Condvar, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_PENDING: usize = 1024;
const IDLE_RESYNC: Duration = Duration::from_secs(5 * 60);

fn watch_directory(
    directory: &Path,
    wake: SyncSender<()>,
    failed: Arc<AtomicBool>,
) -> notify::Result<notify::RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_err() {
            failed.store(true, Ordering::Release);
        }
        let relevant = event.as_ref().map_or(true, |event| {
            !matches!(event.kind, EventKind::Access(_))
                && event
                    .paths
                    .iter()
                    .any(|path| path.is_dir() || path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ljson")))
        });
        if relevant {
            let _ = wake.try_send(());
        }
    })?;
    watcher.watch(directory, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    active: HashMap<BanKey, Vec<Enforcement>>,
    pending: Vec<(u64, Change)>,
    next: u64,
    error: Option<String>,
    warnings: Vec<String>,
    ready: bool,
}

#[derive(Clone, Copy)]
struct Enforcement {
    created: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
}

impl From<&Ban> for Enforcement {
    fn from(ban: &Ban) -> Self {
        Self {
            created: ban.time_of_ban,
            until: ban.effective_expiration(),
        }
    }
}

pub struct Snapshot {
    pub entries: Vec<Entry>,
    pub pending: usize,
    pub error: Option<String>,
    pub warnings: Vec<String>,
}

pub struct BanStore {
    state: Arc<Mutex<State>>,
    updated: Arc<Condvar>,
    wake: SyncSender<()>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    own_file: String,
}

impl BanStore {
    pub fn start(directory: PathBuf, suffix: &str) -> Result<Self, String> {
        Self::start_with_reporter(directory, suffix, |message| log::error!("{message}"))
    }

    pub fn start_with_reporter(directory: PathBuf, suffix: &str, report: fn(&str)) -> Result<Self, String> {
        let own_file = files::filename(suffix)?;
        let state = Arc::new(Mutex::new(State::default()));
        let updated = Arc::new(Condvar::new());
        let worker_updated = Arc::clone(&updated);
        let stop = Arc::new(AtomicBool::new(false));
        let (wake, receiver) = mpsc::sync_channel(32);
        let worker_state = Arc::clone(&state);
        let worker_stop = Arc::clone(&stop);
        let worker_wake = wake.clone();
        let filename = own_file.clone();
        let worker = thread::Builder::new()
            .name("ban-lists".into())
            .spawn(move || {
                let mut watcher = None;
                let mut cache = files::ReadCache::default();
                let watcher_failed = Arc::new(AtomicBool::new(false));
                let mut dirty = true;
                let mut refreshed = Instant::now();
                let mut stopping = None;
                loop {
                    if worker_stop.load(Ordering::Acquire) {
                        stopping.get_or_insert_with(Instant::now);
                    }
                    if watcher_failed.swap(false, Ordering::AcqRel) {
                        watcher = None;
                        dirty = true;
                    }
                    if watcher.is_none() && std::fs::create_dir_all(&directory).is_ok() {
                        watcher = watch_directory(&directory, worker_wake.clone(), Arc::clone(&watcher_failed)).ok();
                    }
                    let (pending, retry) = {
                        let state = worker_state.lock().unwrap_or_else(|p| p.into_inner());
                        (state.pending.clone(), !state.ready || state.error.is_some())
                    };
                    if dirty || retry || !pending.is_empty() || refreshed.elapsed() >= IDLE_RESYNC {
                        let changes: Vec<_> = pending.iter().map(|(_, change)| change.clone()).collect();
                        let result = cache.update(&directory, &filename, &changes);
                        let mut state = worker_state.lock().unwrap_or_else(|p| p.into_inner());
                        let previous_error = state.error.clone();
                        let previous_warnings = state.warnings.clone();
                        match result {
                            Ok(updated) => {
                                let entries = updated.entries;
                                state.warnings = updated.warnings;
                                state.active.clear();
                                for entry in &entries {
                                    if let Some(key) = entry.ban.key() {
                                        state.active.entry(key).or_default().push(Enforcement::from(&entry.ban));
                                    }
                                }
                                state.entries = entries;
                                if let Some((last, _)) = pending.last() {
                                    state.pending.retain(|(id, _)| id > last);
                                }
                                state.ready = true;
                                state.error = watcher
                                    .is_none()
                                    .then(|| "Ban-list directory watcher unavailable".into());
                            }
                            Err(error) => {
                                state.error = Some(error);
                            }
                        }
                        let current_error = state.error.clone();
                        let current_warnings = state.warnings.clone();
                        drop(state);
                        worker_updated.notify_all();
                        if previous_error != current_error {
                            if let Some(error) = current_error.as_deref() {
                                report(error);
                            } else {
                                log::info!("Ban-list synchronization restored");
                            }
                        }
                        if previous_warnings != current_warnings {
                            for warning in &current_warnings {
                                report(warning);
                            }
                            if current_warnings.is_empty() {
                                log::info!("Malformed ban-list lines repaired");
                            }
                        }
                        dirty = false;
                        refreshed = Instant::now();
                    }
                    if let Some(start) = stopping {
                        let state = worker_state.lock().unwrap_or_else(|p| p.into_inner());
                        if state.pending.is_empty() {
                            break;
                        }
                        if start.elapsed() >= Duration::from_secs(3) {
                            drop(state);
                            report("Ban-list shutdown timed out with unsaved operations");
                            break;
                        }
                    }
                    let wait = {
                        let state = worker_state.lock().unwrap_or_else(|p| p.into_inner());
                        if stopping.is_some() || !state.ready || state.error.is_some() || !state.pending.is_empty() {
                            Duration::from_millis(100)
                        } else {
                            IDLE_RESYNC.saturating_sub(refreshed.elapsed())
                        }
                    };
                    match receiver.recv_timeout(wait) {
                        Ok(()) => {
                            // Coalesce events generated by another server's atomic rename.
                            for _ in receiver.try_iter().take(128) {}
                            dirty = true;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .map_err(|_| "Cannot start ban-list worker")?;
        Ok(Self {
            state,
            updated,
            wake,
            stop,
            worker: Some(worker),
            own_file,
        })
    }

    fn queue(&self, change: Change) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|_| "Ban-list lock unavailable")?;
        if state.pending.len() >= MAX_PENDING {
            return Err("Ban-list write queue is full".into());
        }
        state.next = state.next.checked_add(1).ok_or("Ban-list sequence exhausted")?;
        let id = state.next;
        state.pending.push((id, change));
        drop(state);
        let _ = self.wake.try_send(());
        Ok(())
    }

    pub fn ban(&self, mut ban: Ban) -> Result<(), String> {
        ban.normalize()?;
        self.queue(Change::Ban(ban))
    }

    pub fn unban(&self, playfab_id: &str, expired_by: Identity, reason: Option<String>) -> Result<(), String> {
        self.unban_key(BanKey::playfab(playfab_id)?, expired_by, reason)
    }

    pub fn unban_ip(&self, ip: IpAddr, expired_by: Identity, reason: Option<String>) -> Result<(), String> {
        self.unban_key(BanKey::ip(ip), expired_by, reason)
    }

    fn unban_key(&self, key: BanKey, expired_by: Identity, reason: Option<String>) -> Result<(), String> {
        let mut forced_expiration = ForcedExpiration {
            expired_by,
            date: Utc::now(),
            reason,
        };
        forced_expiration.normalize()?;
        self.queue(Change::Unban { key, forced_expiration })
    }

    pub fn is_banned(&self, playfab_id: &str, now: DateTime<Utc>) -> Result<bool, String> {
        self.is_banned_for(&[BanKey::playfab(playfab_id)?], now)
    }

    pub fn is_ip_banned(&self, ip: IpAddr, now: DateTime<Utc>) -> Result<bool, String> {
        self.is_banned_for(&[BanKey::ip(ip)], now)
    }

    /// `ip` must be the server-observed peer address, never a travel option or claimed ID.
    pub fn is_connection_banned(&self, playfab_id: &str, ip: IpAddr, now: DateTime<Utc>) -> Result<bool, String> {
        self.is_banned_for(&[BanKey::playfab(playfab_id)?, BanKey::ip(ip)], now)
    }

    fn is_banned_for(&self, keys: &[BanKey], now: DateTime<Utc>) -> Result<bool, String> {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            return Err("Ban-list worker stopped".into());
        }
        let state = self.state.lock().map_err(|_| "Ban-list lock unavailable")?;
        if !state.ready || state.error.is_some() {
            return Err(state.error.clone().unwrap_or_else(|| "Ban lists are loading".into()));
        }
        for key in keys {
            let mut active = state.active.get(key).cloned().unwrap_or_default();
            for (_, change) in &state.pending {
                match change {
                    Change::Ban(ban) if ban.key().as_ref() == Some(key) => active.push(Enforcement::from(ban)),
                    Change::Unban {
                        key: target,
                        forced_expiration,
                    } if target == key => {
                        for ban in &mut active {
                            if ban.created <= forced_expiration.date
                                && ban.until.is_none_or(|until| until > forced_expiration.date)
                            {
                                ban.until = Some(forced_expiration.date);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if active.iter().any(|ban| ban.until.is_none_or(|until| until > now)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn snapshot(&self) -> Result<Snapshot, String> {
        let state = self.state.lock().map_err(|_| "Ban-list lock unavailable")?;
        let mut files = BTreeMap::new();
        for entry in &state.entries {
            files
                .entry(entry.file.clone())
                .or_insert_with(Vec::new)
                .push(entry.ban.clone());
        }
        let changes: Vec<_> = state.pending.iter().map(|(_, change)| change.clone()).collect();
        files::apply(&mut files, &self.own_file, &changes);
        Ok(Snapshot {
            entries: files::entries(&files),
            pending: state.pending.len(),
            warnings: state.warnings.clone(),
            error: state
                .error
                .clone()
                .or_else(|| (!state.ready).then(|| "Ban lists are loading".into())),
        })
    }

    pub fn flush(&self, timeout: Duration) -> Result<(), String> {
        let state = self.state.lock().map_err(|_| "Ban-list lock unavailable")?;
        let (state, wait) = self.updated.wait_timeout_while(state, timeout, |state| {
            !state.ready || !state.pending.is_empty() || state.error.is_some()
        }).map_err(|_| "Ban-list lock unavailable")?;
        if wait.timed_out() {
            return Err(state.error.clone().unwrap_or_else(|| "Ban-list flush timed out".into()));
        }
        Ok(())
    }
}

impl Drop for BanStore {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.wake.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
