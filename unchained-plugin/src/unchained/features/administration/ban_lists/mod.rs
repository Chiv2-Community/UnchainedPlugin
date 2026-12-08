//! Shared account and IP bans. Game-thread calls perform no filesystem I/O.
use crate::unchained::tools::jsonl_collection::{self as jsonl, JsonlCollection, JsonlEntry, Snapshot};
use chrono::{DateTime, Utc};
use model::ForcedExpiration;
pub(crate) use model::{Ban, BanKey, BanType, Identity};
#[cfg(feature = "cli_commands")]
pub(crate) use render::{details, history, summary};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    path::PathBuf,
    time::Duration,
};

mod model;
#[cfg_attr(
    not(feature = "cli_commands"),
    allow(dead_code, reason = "Shared console report renderers")
)]
mod render;

pub const NAME: &str = "ban-list.jsonl";
const MINIMUM_ARCHIVE_PREFIX: usize = 1000;

type Records = JsonlCollection<BanKey, Ban>;

pub struct BanStore(Records);

impl BanStore {
    pub fn ban(&self, ban: Ban) -> Result<(), String> {
        self.0.insert(ban).map(drop).map_err(|error| error.to_string())
    }

    pub fn unban_key(&self, key: BanKey, expired_by: Identity, reason: Option<String>) -> Result<(), String> {
        self.unban(
            key,
            ForcedExpiration {
                expired_by,
                date: Utc::now(),
                reason,
            },
        )
    }

    #[cfg(feature = "cli_commands")]
    pub(crate) fn report(&self, query: Option<&str>) -> Result<render::BanReport, String> {
        self.0.read(|snapshot| {
            let saved = snapshot.entries().iter().filter(|e| !e.pending).map(|e| &e.value);
            render::select(saved, query)
        })
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> Result<Vec<Ban>, String> {
        self.0.read(|snapshot| {
            snapshot
                .entries()
                .iter()
                .filter(|e| !e.pending)
                .map(|e| e.value.clone())
                .collect()
        })
    }

    pub fn flush(&self, timeout: Duration) -> Result<(), String> {
        self.0.flush(timeout)
    }

    fn unban(&self, key: BanKey, mut expiration: ForcedExpiration) -> Result<(), String> {
        expiration.normalize()?;
        let ban_type = key.ban_type();
        self.0
            .update(key, move |ban| {
                // The collection already matched the exact key, including audit identities.
                if ban.ban_type != ban_type || !ban.is_active(expiration.date) {
                    return None;
                }
                let mut ban = ban.clone();
                ban.forced_expiration = Some(expiration.clone());
                Some(ban)
            })
            .map(drop)
    }
}

impl Drop for BanStore {
    fn drop(&mut self) {
        if self.0.has_pending_writes() {
            if let Err(error) = self.flush(Duration::from_secs(3)) {
                log::error!("Ban-list shutdown with unsaved changes: {error}");
            }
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

/// `ip` must be the server-observed peer address, not a travel option.
pub(super) fn denial_message(
    store: &BanStore,
    playfab_id: Option<&str>,
    ip: IpAddr,
    now: DateTime<Utc>,
) -> Result<Option<String>, String> {
    let account = playfab_id.map(BanKey::playfab).transpose()?;
    store.0.read(|snapshot| {
        let mut confirmed = HashMap::new();
        account.into_iter().chain([BanKey::ip(ip)]).find_map(|key| {
            snapshot
                .matching(&key)
                .filter(|e| e.value.ban_type == key.ban_type() && e.value.is_active(now))
                .filter(|e| {
                    if !e.pending {
                        return true;
                    }
                    // A retry can match a saved event under a different enforcement address.
                    let (subject, time) = e.value.record_id();
                    let saved = confirmed.entry(subject).or_insert_with_key(|subject| {
                        snapshot
                            .matching(subject)
                            .filter(|row| !row.pending)
                            .filter_map(|row| {
                                let (id, time) = row.value.record_id();
                                (id == *subject).then_some(time)
                            })
                            .collect::<HashSet<_>>()
                    });
                    !saved.contains(&time)
                })
                .max_by_key(|e| e.value.time_of_ban)
                .map(|e| render::denial_message(e.value.reason.as_deref()))
        })
    })
}

fn open_with_options(path: PathBuf, options: jsonl::CollectionOptions) -> Result<BanStore, String> {
    const ARCHIVE_SUFFIX: &[u8] = b".archive.jsonl";
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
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
    let policy = jsonl::WritePolicy {
        rotation: Some(jsonl::RotationPolicy {
            archive: if default_name {
                path.with_file_name("ban-list.archive.jsonl")
            } else {
                path.with_added_extension("custom.archive.jsonl")
            },
            expired: |ban: &Ban| ban.effective_expiration().is_some_and(|end| end <= Utc::now()),
            minimum_prefix: MINIMUM_ARCHIVE_PREFIX,
        }),
        equivalent: Some(|a: &Ban, b: &Ban| a.record_id() == b.record_id()),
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
    .map(BanStore)
}

fn log_ban_changes(old: &Snapshot<BanKey, Ban>, incoming: &[JsonlEntry<Ban>], replace: bool, startup: bool) {
    let bans = incoming.iter().map(|entry| &entry.value);
    let log_added = |ban: &Ban| sinfo!("{}", render::ban_added(ban));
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

#[cfg(test)]
mod tests;
