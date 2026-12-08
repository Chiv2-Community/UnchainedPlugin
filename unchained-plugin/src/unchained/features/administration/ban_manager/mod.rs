//! Shared account and IP bans. Game-thread calls perform no filesystem I/O.
use crate::unchained::tools::jsonl_collection::{self as jsonl, JsonlCollection, JsonlEntry, LoadChange, Snapshot};
use chrono::{DateTime, Utc};
use model::ForcedExpiration;
pub(crate) use model::{Ban, BanKey, BanType, Identity};
#[cfg(feature = "cli_commands")]
pub(crate) use render::{details, history, summary};
use std::{collections::HashSet, net::IpAddr, path::PathBuf, time::Duration};

mod model;
#[cfg_attr(
    not(feature = "cli_commands"),
    allow(dead_code, reason = "Shared console report renderers")
)]
mod render;

pub const NAME: &str = "ban-list.jsonl";
const MINIMUM_ARCHIVE_PREFIX: usize = 1000;

type RecordId = (BanKey, DateTime<Utc>);
type Records = JsonlCollection<RecordId, BanKey, Ban>;

pub struct BanManager(Records);

impl BanManager {
    pub(crate) fn open(path: PathBuf, check_interval: Duration) -> Result<Self, String> {
        Self::open_with_options(
            path,
            jsonl::CollectionOptions {
                check_interval,
                ..Default::default()
            },
        )
    }

    /// Bans targeting this account or IP, regardless of expiration. Saved rows are
    /// in file order, followed by queued bans in insertion order. Retries are omitted.
    #[cfg_attr(not(test), allow(dead_code, reason = "Keyed ban history API"))]
    pub fn get_bans(&self, key: &BanKey) -> Result<Vec<Ban>, String> {
        self.0.read(|snapshot| bans_for_key(snapshot, key).cloned().collect())
    }

    /// Most recently created ban from the same rows as `get_bans`, active or not.
    /// The later row wins ties. Returns `None` when the key has no bans.
    #[cfg_attr(not(test), allow(dead_code, reason = "Keyed ban history API"))]
    pub fn get_latest_ban(&self, key: &BanKey) -> Result<Option<Ban>, String> {
        self.0
            .read(|snapshot| bans_for_key(snapshot, key).max_by_key(|ban| ban.time_of_ban).cloned())
    }

    /// Whether an active ban enforces this account or IP key at `now`.
    #[cfg_attr(not(test), allow(dead_code, reason = "Admission requests the denial reason instead"))]
    pub fn is_banned(&self, key: &BanKey, now: DateTime<Utc>) -> Result<bool, String> {
        self.0
            .read(|snapshot| bans_for_key(snapshot, key).any(|ban| ban.is_active(now)))
    }

    /// `ip` must be the server-observed peer address, not a travel option.
    pub(super) fn denial_message(
        &self,
        playfab_id: Option<&str>,
        ip: IpAddr,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        let account = playfab_id.map(BanKey::playfab).transpose()?;
        self.0.read(|snapshot| {
            account.into_iter().chain([BanKey::ip(ip)]).find_map(|key| {
                bans_for_key(snapshot, &key)
                    .filter(|ban| ban.is_active(now))
                    .max_by_key(|ban| ban.time_of_ban)
                    .map(|ban| render::denial_message(ban.reason.as_deref()))
            })
        })
    }

    fn open_with_options(path: PathBuf, options: jsonl::CollectionOptions) -> Result<Self, String> {
        let path = std::path::absolute(path).map_err(|error| error.to_string())?;
        let policy = jsonl::WritePolicy {
            rotation: Some(jsonl::RotationPolicy {
                archive: archive_path(&path)?,
                expired: |ban: &Ban| ban.effective_expiration().is_some_and(|end| end <= Utc::now()),
                minimum_prefix: MINIMUM_ARCHIVE_PREFIX,
            }),
            key: Some(Ban::record_id),
        };
        Records::start_with_policy(
            path,
            Ban::indexes,
            options,
            Ban::normalize,
            log_ban_changes,
            false,
            policy,
        )
        .map(Self)
    }

    pub fn ban(&self, ban: Ban) -> Result<(), String> {
        self.0.insert(ban).map(drop).map_err(|error| error.to_string())
    }

    pub fn unban_key(&self, key: BanKey, expired_by: Identity, reason: Option<String>) -> Result<(), String> {
        let mut expiration = ForcedExpiration {
            expired_by,
            date: Utc::now(),
            reason,
        };
        expiration.normalize()?;
        let ban_type = key.ban_type();
        self.0
            .update(key, move |ban| {
                // Audit identities are indexed too; only unban the enforcement target.
                (ban.ban_type == ban_type && ban.is_active(expiration.date)).then(|| Ban {
                    forced_expiration: Some(expiration.clone()),
                    ..ban.clone()
                })
            })
            .map(drop)
    }

    #[cfg(feature = "cli_commands")]
    pub(crate) fn report(&self, query: Option<&str>) -> Result<render::BanReport, String> {
        self.0.read(|snapshot| {
            let saved = snapshot.entries().filter(|e| !e.pending).map(|e| &e.value);
            render::select(saved, query)
        })
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> Result<Vec<Ban>, String> {
        self.0.read(|snapshot| {
            snapshot
                .entries()
                .filter(|e| !e.pending)
                .map(|e| e.value.clone())
                .collect()
        })
    }

    pub fn flush(&self, timeout: Duration) -> Result<(), String> {
        self.0.flush(timeout)
    }
}

impl Drop for BanManager {
    fn drop(&mut self) {
        if self.0.has_pending_writes() {
            if let Err(error) = self.flush(Duration::from_secs(3)) {
                log::error!("Ban-list shutdown with unsaved changes: {error}");
            }
        }
    }
}

fn bans_for_key<'a>(snapshot: &'a Snapshot<RecordId, BanKey, Ban>, key: &BanKey) -> impl Iterator<Item = &'a Ban> {
    let target = key.ban_type();
    snapshot
        .matching(key)
        .filter(move |e| e.value.ban_type == target)
        // Only the first insert for an event can become a saved ban.
        .filter(|e| {
            !e.pending
                || snapshot
                    .get_by_key(&e.value.record_id())
                    .is_some_and(|first| std::ptr::eq(first, *e))
        })
        .map(|e| &e.value)
}

fn archive_path(path: &std::path::Path) -> Result<PathBuf, String> {
    const ARCHIVE_SUFFIX: &[u8] = b".archive.jsonl";
    let filename = path.file_name().ok_or("Expected a ban-list filename")?;
    if jsonl::has_lock_suffix(filename) {
        return Err("Active ban-list filenames must not end in .lock".into());
    }
    let filename = filename.as_encoded_bytes();
    if filename
        .last_chunk::<{ ARCHIVE_SUFFIX.len() }>()
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(ARCHIVE_SUFFIX))
    {
        return Err("Active ban-list filenames must not end in .archive.jsonl".into());
    }
    let default_name = filename == NAME.as_bytes() || (cfg!(windows) && filename.eq_ignore_ascii_case(NAME.as_bytes()));
    Ok(if default_name {
        path.with_file_name("ban-list.archive.jsonl")
    } else {
        path.with_added_extension("custom.archive.jsonl")
    })
}

fn log_ban_changes(old: &Snapshot<RecordId, BanKey, Ban>, incoming: &[JsonlEntry<Ban>], change: LoadChange) {
    let bans = incoming.iter().map(|entry| &entry.value);
    let log_added = |ban: &Ban| sinfo!("{}", render::ban_added(ban));
    match change {
        LoadChange::Initial => {
            let players = unique_player_count(bans);
            sinfo!("Loaded {} ban records for {players} unique players", incoming.len());
        }
        LoadChange::Replace => old.additions(bans, Ban::record_id).for_each(log_added),
        LoadChange::Append => bans.for_each(log_added),
    }
}

fn unique_player_count<'a>(bans: impl Iterator<Item = &'a Ban>) -> usize {
    bans.map(Ban::subject).collect::<HashSet<_>>().len()
}

#[cfg(test)]
mod tests;
