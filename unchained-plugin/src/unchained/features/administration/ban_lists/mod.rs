//! Shared host-local account and IP bans. Admission performs no filesystem I/O.
mod model;
mod render;
use crate::unchained::tools::jsonl_collection::{
    CollectionOptions, JsonlCollection, JsonlEntry, LoadChange, Snapshot, WritePolicy,
};
use chrono::{DateTime, Utc};
use model::{Ban, BanKey};
use std::{collections::HashSet, net::IpAddr, path::PathBuf, time::Duration};

pub const NAME: &str = "ban-list.jsonl";
pub(super) type BanStore = JsonlCollection<RecordId, BanKey, Ban>;
type RecordId = (BanKey, DateTime<Utc>);

pub(super) fn open(path: PathBuf, interval: Duration) -> Result<BanStore, String> {
    let options = CollectionOptions {
        check_interval: interval,
        ..Default::default()
    };
    JsonlCollection::start_with_policy(
        path,
        Ban::indexes,
        options,
        Ban::normalize,
        log_ban_changes,
        false,
        WritePolicy {
            key: Some(Ban::record_id),
            rotation: None,
        },
    )
}
pub(super) fn denial_message(
    store: &BanStore,
    account: Option<&str>,
    ip: IpAddr,
    now: DateTime<Utc>,
) -> Result<Option<String>, String> {
    let account = account.map(BanKey::playfab).transpose()?;
    store.read(|snapshot| {
        account
            .into_iter()
            .chain(std::iter::once(BanKey::ip(ip)))
            .find_map(|key| {
                snapshot
                    .matching(&key)
                    .map(|e| &e.value)
                    .filter(|ban| key.enforces(ban.ban_type) && ban.is_active(now))
                    .max_by_key(|ban| ban.time_of_ban)
                    .map(|ban| render::denial_message(ban.reason.as_deref()))
            })
    })
}

#[cfg(test)]
mod tests;

fn log_ban_changes(old: &Snapshot<RecordId, BanKey, Ban>, incoming: &[JsonlEntry<Ban>], change: LoadChange) {
    let bans = incoming.iter().map(|entry| &entry.value);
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
