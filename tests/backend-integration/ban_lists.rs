#[path = "../../unchained-plugin/src/unchained/features/ban_lists/mod.rs"]
pub mod ban_lists;

mod unchained {
    pub mod features {
        pub use crate::ban_lists;
    }
}
#[path = "../../unchained-plugin/src/unchained/modules/commands/bans.rs"]
mod commands;
use clap::Parser;
use test_case::test_case;
use commands::{AccountBanCommand, BanByIp, BanHistory, UnbanByIp};

fn parse<T: Parser>(line: &str) -> Result<T, String> {
    T::try_parse_from(shlex::split(line).ok_or("Invalid quoting")?).map_err(|e| e.to_string())
}

#[test]
fn account_commands_store_actor_and_target_and_unban_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "Host").unwrap();
    let actor = Identity { playfab_id: Some("ABC".into()), ..Identity::console() };
    let command = parse::<AccountBanCommand>("admin BanByName \"Player One\" 12 repeat abuse").unwrap();
    let kick = command.execute(&store, actor.clone(), |target, by_name| {
        assert!(by_name);
        assert_eq!(target, "Player One");
        Ok((Identity { playfab_id: Some("DEF".into()), ..Identity::default() }, Some(42)))
    }).unwrap();
    assert_eq!(kick, Some((42, "repeat abuse".into())));
    store.flush(Duration::from_secs(3)).unwrap();
    let record = &files::read(dir.path()).unwrap().files["Host.ljson"][0];
    assert_eq!(record.banned_by, actor);
    assert!(record.is_active(Utc::now()));
    parse::<AccountBanCommand>("admin UnbanById DEF appeal accepted").unwrap()
        .execute::<()>(&store, actor, |_, _| panic!("unban should not require a connected player"))
        .unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert!(!store.is_banned("DEF", Utc::now()).unwrap());
    assert_eq!(AccountBanCommand::name("bAnById"), Some("BanById"));
    assert_eq!(AccountBanCommand::name("ListPlayers"), None);
}

use ban_lists::{
    files,
    model::{Ban, BanKey, BanType, ForcedExpiration, Identity},
    BanStore,
};
use chrono::{TimeDelta, Utc};
use std::{
    fs, thread,
    time::{Duration, Instant},
};

fn ban(id: &str) -> Ban {
    Ban {
        ban_type: BanType::Account,
        offender: Identity {
            name: Some("Player".into()),
            playfab_id: Some(id.into()),
            network_id: Some("network-at-ban".into()),
            ip_address: Some("192.0.2.1".parse().unwrap()),
        },
        banned_by: Identity {
            name: Some("Moderator".into()),
            playfab_id: Some("DEF".into()),
            network_id: Some("moderator-network".into()),
            ip_address: Some("2001:db8::1".parse().unwrap()),
        },
        reason: Some("Controlled test".into()),
        expiration: None,
        time_of_ban: Utc::now(),
        ban_duration: None,
        forced_expiration: None,
    }
}

fn eventually(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !predicate() {
        assert!(Instant::now() < deadline, "background state did not converge");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn model_requires_identity_and_creation_time_and_normalizes_duration() {
    let mut timed = ban("abc");
    timed.ban_duration = Some("12 hours".into());
    timed.normalize().unwrap();
    assert_eq!(timed.playfab_id(), "ABC");
    assert_eq!(timed.expiration, Some(timed.time_of_ban + TimeDelta::hours(12)));
    assert!(timed.is_active(timed.time_of_ban));
    assert!(!timed.is_active(timed.expiration.unwrap()));
    let mut invalid = ban("not-an-id");
    assert!(invalid.normalize().is_err());
    let mut missing = serde_json::to_value(&timed).unwrap();
    missing.as_object_mut().unwrap().remove("time_of_ban");
    assert!(serde_json::from_value::<Ban>(missing).is_err());
}

#[test]
fn background_save_survives_restart_with_all_audit_fields() {
    let dir = tempfile::tempdir().unwrap();
    let original = ban("ABC");
    {
        let store = BanStore::start(dir.path().into(), "Server-A").unwrap();
        store.flush(Duration::from_secs(3)).unwrap();
        store.ban(original.clone()).unwrap();
        assert_eq!(store.is_banned("abc", Utc::now()), Ok(true));
        store.flush(Duration::from_secs(3)).unwrap();
    }
    let text = fs::read_to_string(dir.path().join("Server-A.ljson")).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert_eq!(serde_json::from_str::<Ban>(text.trim()).unwrap(), original);
    let store = BanStore::start(dir.path().into(), "Server-A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    assert_eq!(
        store.snapshot().unwrap().entries[0].ban.offender.network_id.as_deref(),
        Some("network-at-ban")
    );
}

#[test]
fn directory_notifications_share_bans_unbans_and_deletions() {
    let dir = tempfile::tempdir().unwrap();
    let a = BanStore::start(dir.path().into(), "A").unwrap();
    let b = BanStore::start(dir.path().into(), "B").unwrap();
    a.flush(Duration::from_secs(3)).unwrap();
    b.flush(Duration::from_secs(3)).unwrap();
    a.ban(ban("ABC")).unwrap();
    a.flush(Duration::from_secs(3)).unwrap();
    eventually(|| b.is_banned("ABC", Utc::now()) == Ok(true));
    b.unban("ABC", Identity::console(), None).unwrap();
    b.flush(Duration::from_secs(3)).unwrap();
    eventually(|| a.is_banned("ABC", Utc::now()) == Ok(false));
    assert_eq!(a.snapshot().unwrap().entries.len(), 1, "unban retains the audit record");
    b.ban(ban("ABC")).unwrap();
    b.flush(Duration::from_secs(3)).unwrap();
    eventually(|| a.is_banned("ABC", Utc::now()) == Ok(true));
    fs::remove_file(dir.path().join("B.ljson")).unwrap();
    eventually(|| a.is_banned("ABC", Utc::now()) == Ok(false));
}

#[test]
fn concurrent_servers_preserve_each_others_records() {
    let dir = tempfile::tempdir().unwrap();
    let stores: Vec<_> = (0..4)
        .map(|i| BanStore::start(dir.path().into(), &format!("Server-{i}")).unwrap())
        .collect();
    thread::scope(|scope| {
        for (i, store) in stores.iter().enumerate() {
            scope.spawn(move || {
                store.ban(ban(&format!("{i:X}ABC"))).unwrap();
                store.flush(Duration::from_secs(3)).unwrap();
            });
        }
    });
    for store in &stores {
        eventually(|| store.snapshot().unwrap().entries.len() == 4);
    }
    assert_eq!(files::read(dir.path()).unwrap().files.len(), 4);
}

#[test]
fn malformed_files_warn_and_recover_on_repair() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("External.ljson"), "{invalid\n").unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    eventually(|| !store.snapshot().unwrap().warnings.is_empty());
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(false));
    fs::write(
        dir.path().join("External.ljson"),
        format!("{}\n", serde_json::to_string(&ban("ABC")).unwrap()),
    )
    .unwrap();
    eventually(|| store.is_banned("ABC", Utc::now()) == Ok(true));
    assert!(store.snapshot().unwrap().warnings.is_empty());
}

#[test]
fn expired_entries_are_displayed_but_not_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let mut expired = ban("ABC");
    expired.time_of_ban -= TimeDelta::hours(2);
    expired.expiration = Some(expired.time_of_ban + TimeDelta::hours(1));
    files::update(dir.path(), "A.ljson", &[files::Change::Ban(expired)]).unwrap();
    let store = BanStore::start(dir.path().into(), "B").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(false));
    let snapshot = store.snapshot().unwrap();
    assert!(ban_lists::render::summary(&snapshot.entries, Utc::now()).contains("Expired"));
    let details = ban_lists::render::details(&snapshot.entries, "Player", Utc::now());
    for value in [
        "ABC",
        "Moderator",
        "DEF",
        "network-at-ban",
        "Controlled test",
        "A.ljson",
    ] {
        assert!(details.contains(value), "{value}");
    }
}

#[test]
fn file_names_cannot_escape_the_ban_directory_or_alias_windows_devices() {
    for bad in ["", "../outside", r"a\b", "a/b", "CON", "LPT1", "file.", "file ", "a:b"] {
        assert!(files::filename(bad).is_err(), "{bad}");
    }
    assert_eq!(files::filename("Server A").unwrap(), "Server A.ljson");
}

#[test]
fn servers_using_the_same_suffix_do_not_overwrite_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let a = BanStore::start(dir.path().into(), "Shared").unwrap();
    let b = BanStore::start(dir.path().into(), "Shared").unwrap();
    thread::scope(|scope| {
        scope.spawn(|| {
            a.ban(ban("ABC")).unwrap();
            a.flush(Duration::from_secs(3)).unwrap();
        });
        scope.spawn(|| {
            b.ban(ban("DEF")).unwrap();
            b.flush(Duration::from_secs(3)).unwrap();
        });
    });
    assert_eq!(files::read(dir.path()).unwrap().files["Shared.ljson"].len(), 2);
}

#[test]
fn retrying_a_saved_ban_does_not_resurrect_an_unbanned_record() {
    let dir = tempfile::tempdir().unwrap();
    let original = ban("ABC");
    let change = files::Change::Ban(original.clone());
    files::update(dir.path(), "A.ljson", &[change.clone()]).unwrap();
    files::update(
        dir.path(),
        "A.ljson",
        &[files::Change::Unban {
            key: BanKey::playfab("ABC").unwrap(),
            forced_expiration: ForcedExpiration {
                expired_by: Identity::console(),
                date: Utc::now(),
                reason: None,
            },
        }],
    )
    .unwrap();
    let entries = files::update(dir.path(), "A.ljson", &[change]).unwrap().entries;
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].ban.is_active(Utc::now()));
}

#[test]
fn unreadable_files_keep_last_snapshot_and_block_admission_until_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.ban(ban("ABC")).unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let file = dir.path().join("Blocked.ljson");
    fs::create_dir(&file).unwrap();
    eventually(|| store.snapshot().unwrap().error.is_some());
    assert_eq!(store.snapshot().unwrap().entries.len(), 1);
    assert!(store.is_banned("DEF", Utc::now()).is_err());
    fs::remove_dir(&file).unwrap();
    eventually(|| store.is_banned("DEF", Utc::now()) == Ok(false));
}

#[test]
fn drop_drains_queued_writes_even_during_brief_lock_contention() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let lock = files::lock(dir.path(), "A.ljson").unwrap();
    store.ban(ban("ABC")).unwrap();
    thread::scope(|scope| {
        let dropped = scope.spawn(move || drop(store));
        thread::sleep(Duration::from_millis(150));
        drop(lock);
        dropped.join().unwrap();
    });
    assert_eq!(files::read(dir.path()).unwrap().files["A.ljson"].len(), 1);
}

#[test]
fn resync_detects_same_size_edits_and_deleted_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("B.ljson");
    let record = serde_json::to_string(&ban("ABC")).unwrap();
    fs::write(&path, &record).unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let mut cache = files::ReadCache::default();
    let scan = |cache: &mut files::ReadCache| cache.update(dir.path(), "A.ljson", &[]).unwrap().entries;
    assert_eq!(scan(&mut cache)[0].ban.playfab_id(), "ABC");
    fs::write(&path, record.replace("ABC", "DEF")).unwrap();
    fs::File::options().write(true).open(&path).unwrap()
        .set_modified(modified + Duration::from_secs(10)).unwrap();
    assert_eq!(scan(&mut cache)[0].ban.playfab_id(), "DEF");
    fs::remove_file(path).unwrap();
    assert!(scan(&mut cache).is_empty());
}

#[test]
fn a_locked_suffix_allows_refresh_and_other_writers() {
    let dir = tempfile::tempdir().unwrap();
    let change = files::Change::Ban(ban("ABC"));
    let _lock = files::lock(dir.path(), "A.ljson").unwrap();
    assert!(files::update(dir.path(), "A.ljson", std::slice::from_ref(&change)).is_err());
    files::update(dir.path(), "B.ljson", &[change]).unwrap();
    assert_eq!(files::update(dir.path(), "A.ljson", &[]).unwrap().entries.len(), 1);
}

#[test]
fn tables_sanitize_control_characters_and_match_names_or_ids() {
    let mut record = ban("ABC");
    record.offender.name = Some("Player\nName".into());
    record.reason = Some("\x1b[31mreason\ttext".into());
    let entries = vec![files::Entry {
        file: "A.ljson".into(),
        ban: record,
    }];
    let summary = ban_lists::render::summary(&entries, Utc::now());
    assert!(summary.contains("Player Name"));
    assert!(!summary.contains('\x1b'));
    let details = ban_lists::render::details(&entries, "abc", Utc::now());
    assert!(details.contains("Offender network ID"));
    assert!(!details.contains('\x1b'));
    assert!(ban_lists::render::details(&entries, "player\nname", Utc::now()).contains("ABC"));
    assert_eq!(
        ban_lists::render::details(&entries, "missing", Utc::now()),
        "No matching bans."
    );
}

#[test]
fn folder_override_is_used_verbatim_and_default_keeps_the_host_local_layout() {
    let override_folder = std::path::Path::new("custom/shared bans");
    assert_eq!(
        files::directory(Some(override_folder)),
        Some(override_folder.to_path_buf())
    );
    let expected = std::env::var_os("LOCALAPPDATA").map(|base| {
        std::path::PathBuf::from(base)
            .join("Chivalry 2")
            .join("unchained")
            .join("hosting")
            .join("ban-lists")
    });
    assert_eq!(files::directory(None), expected);
}

#[test]
fn unban_preserves_original_expiration_and_shares_actor_audit_across_files_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut timed = ban("ABC");
    timed.expiration = Some(timed.time_of_ban + TimeDelta::days(365));
    timed.ban_duration = Some("365 days".into());
    let permanent = ban("ABC");
    files::update(dir.path(), "A.ljson", &[files::Change::Ban(timed.clone())]).unwrap();
    files::update(dir.path(), "B.ljson", &[files::Change::Ban(permanent.clone())]).unwrap();
    let actor = Identity {
        name: Some("Unbanning moderator".into()),
        playfab_id: Some("def".into()),
        network_id: Some("network-at-unban".into()),
        ip_address: Some("192.0.2.2".parse().unwrap()),
    };
    let a = BanStore::start(dir.path().into(), "A").unwrap();
    let b = BanStore::start(dir.path().into(), "B").unwrap();
    a.flush(Duration::from_secs(3)).unwrap();
    b.flush(Duration::from_secs(3)).unwrap();
    a.unban("abc", actor, Some("Appeal accepted".into())).unwrap();
    assert_eq!(a.is_banned("ABC", Utc::now()), Ok(false));
    a.flush(Duration::from_secs(3)).unwrap();
    eventually(|| b.is_banned("ABC", Utc::now()) == Ok(false));
    let records = files::read(dir.path()).unwrap().files;
    for (name, original) in [("A.ljson", timed), ("B.ljson", permanent)] {
        let saved = &records[name][0];
        let forced = saved.forced_expiration.as_ref().unwrap();
        assert_eq!(forced.expired_by.name.as_deref(), Some("Unbanning moderator"));
        assert_eq!(forced.expired_by.playfab_id.as_deref(), Some("DEF"));
        assert_eq!(forced.expired_by.network_id.as_deref(), Some("network-at-unban"));
        assert!(forced.date >= original.time_of_ban);
        assert_eq!(forced.reason.as_deref(), Some("Appeal accepted"));
        let mut without_unban = saved.clone();
        without_unban.forced_expiration = None;
        assert_eq!(without_unban, original);
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join(name)).unwrap()).unwrap();
        assert!(json["forced_expiration"]["date"].is_string());
        assert_eq!(json["forced_expiration"]["reason"], "Appeal accepted");
        assert_eq!(json["forced_expiration"]["expired_by"]["playfab_id"], "DEF");
    }
    let details = ban_lists::render::details(&b.snapshot().unwrap().entries, "ABC", Utc::now());
    for text in [
        "Forced expiration",
        "Unbanning moderator",
        "network-at-unban",
        "DEF",
        "Unban reason",
        "Appeal accepted",
    ] {
        assert!(details.contains(text));
    }
    drop(a);
    drop(b);
    let restarted = BanStore::start(dir.path().into(), "A").unwrap();
    restarted.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(restarted.is_banned("ABC", Utc::now()), Ok(false));
    assert!(restarted
        .snapshot()
        .unwrap()
        .entries
        .iter()
        .all(|entry| { entry.ban.forced_expiration.as_ref().unwrap().reason.as_deref() == Some("Appeal accepted") }));
}

#[test]
fn external_forced_expiration_edits_are_watched_and_new_bans_still_apply() {
    let dir = tempfile::tempdir().unwrap();
    let original = ban("ABC");
    files::update(dir.path(), "External.ljson", &[files::Change::Ban(original.clone())]).unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    let mut edited = original.clone();
    edited.forced_expiration = Some(ForcedExpiration {
        expired_by: Identity::console(),
        date: Utc::now(),
        reason: Some("External appeal decision".into()),
    });
    let file = dir.path().join("External.ljson");
    fs::write(&file, format!("{}\n", serde_json::to_string(&edited).unwrap())).unwrap();
    eventually(|| store.is_banned("ABC", Utc::now()) == Ok(false));
    // A repeated unban must not replace the original unbanning actor/date.
    store
        .unban("ABC", original.banned_by.clone(), Some("Repeated request".into()))
        .unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(files::read(dir.path()).unwrap().files["External.ljson"][0], edited);
    store.ban(ban("ABC")).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
}

#[test]
fn forced_expiration_validates_actor_and_date_and_never_extends_a_ban() {
    let mut record = ban("ABC");
    record.time_of_ban -= TimeDelta::days(2);
    record.expiration = Some(record.time_of_ban + TimeDelta::days(1));
    record.forced_expiration = Some(ForcedExpiration {
        expired_by: Identity::console(),
        date: Utc::now(),
        reason: None,
    });
    record.normalize().unwrap();
    assert_eq!(record.effective_expiration(), record.expiration);
    assert!(!record.is_active(Utc::now()));
    let forced = record.forced_expiration.as_mut().unwrap();
    forced.expired_by.playfab_id = Some("invalid".into());
    assert!(record.normalize().is_err());
    let forced = record.forced_expiration.as_mut().unwrap();
    forced.expired_by = Identity::console();
    forced.date = record.time_of_ban - TimeDelta::seconds(1);
    assert!(record.normalize().is_err());
}

#[test]
fn delayed_unban_does_not_clear_newer_bans() {
    let dir = tempfile::tempdir().unwrap();
    let time = Utc::now();
    let mut newer = ban("ABC");
    newer.time_of_ban = time + TimeDelta::minutes(1);
    files::update(dir.path(), "B.ljson", &[files::Change::Ban(newer)]).unwrap();
    files::update(
        dir.path(),
        "A.ljson",
        &[files::Change::Unban {
            key: BanKey::playfab("ABC").unwrap(),
            forced_expiration: ForcedExpiration {
                expired_by: Identity::console(),
                date: time,
                reason: None,
            },
        }],
    )
    .unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    store.unban("ABC", Identity::console(), None).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    assert!(files::read(dir.path()).unwrap().files["B.ljson"][0]
        .forced_expiration
        .is_none());
}

#[test]
fn unban_reason_is_optional_bounded_and_sanitized_for_display() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.ban(ban("ABC")).unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert!(store.unban("ABC", Identity::console(), Some("é".repeat(2049))).is_err());
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    store
        .unban("ABC", Identity::console(), Some("Appeal\naccepted\x1b".into()))
        .unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let snapshot = store.snapshot().unwrap();
    let details = ban_lists::render::details(&snapshot.entries, "ABC", Utc::now());
    assert!(details.contains("Appeal accepted "));
    assert!(!details.contains('\x1b'));
    let mut record = snapshot.entries[0].ban.clone();
    record.forced_expiration.as_mut().unwrap().reason = Some("x".repeat(4097));
    assert!(record.normalize().is_err());
    record.forced_expiration.as_mut().unwrap().reason = Some("é".repeat(2048));
    record.normalize().unwrap();
    record.forced_expiration.as_mut().unwrap().reason = None;
    let json = serde_json::to_value(&record).unwrap();
    assert!(json["forced_expiration"].get("reason").is_none());
    assert_eq!(serde_json::from_value::<Ban>(json).unwrap(), record);
}

#[test]
fn repeated_malformed_lines_do_not_stop_the_watcher_or_hide_valid_neighbors() {
    let dir = tempfile::tempdir().unwrap();
    let original = ban("ABC");
    let valid = serde_json::to_vec(&original).unwrap();
    let file = dir.path().join("External.ljson");
    fs::write(&file, &valid).unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();

    let mut missing_time = serde_json::to_value(&original).unwrap();
    missing_time.as_object_mut().unwrap().remove("time_of_ban");
    let mut bad_id = original.clone();
    bad_id.offender.playfab_id = Some("not-an-id".into());
    let mut bad_duration = original.clone();
    bad_duration.ban_duration = Some("not-a-duration".into());
    let mut bad_date = serde_json::to_value(&original).unwrap();
    bad_date["forced_expiration"] = serde_json::json!({
        "expired_by": Identity::console(), "date": "not-a-date"
    });
    let mut bad_reason = original.clone();
    bad_reason.reason = Some("x".repeat(4097));
    let deeply_nested = format!("{}0{}", "[".repeat(256), "]".repeat(256));
    let cases = [
        (b"{truncated".to_vec(), "invalid JSON record"),
        (serde_json::to_vec(&missing_time).unwrap(), "invalid JSON record"),
        (serde_json::to_vec(&bad_id).unwrap(), "invalid PlayFab ID"),
        (serde_json::to_vec(&bad_duration).unwrap(), "invalid ban duration"),
        (serde_json::to_vec(&bad_date).unwrap(), "invalid JSON record"),
        (serde_json::to_vec(&bad_reason).unwrap(), "ban field exceeds limit"),
        (deeply_nested.into_bytes(), "invalid JSON record"),
        (vec![b'x'; 16 * 1024 + 1], "record exceeds size limit"),
        (vec![0xff, 0xfe], "not UTF-8"),
    ];
    for (malformed, expected_error) in cases {
        // Both valid neighbors must load even when the middle record is malformed.
        let mut contents = valid.clone();
        contents.extend_from_slice(b"\n\n");
        contents.extend_from_slice(&malformed);
        contents.push(b'\n');
        contents.extend_from_slice(&serde_json::to_vec(&ban("DEF")).unwrap());
        fs::write(&file, &contents).unwrap();
        eventually(|| {
            let snapshot = store.snapshot().unwrap();
            snapshot.entries.len() == 2 && snapshot.warnings.iter().any(|error| error.contains(expected_error))
        });
        let snapshot = store.snapshot().unwrap();
        assert!(snapshot.error.is_none());
        assert!(snapshot
            .warnings
            .iter()
            .any(|error| error.contains("External.ljson, line 3")));
        assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
        assert_eq!(store.is_banned("DEF", Utc::now()), Ok(true));
        assert_eq!(
            snapshot
                .entries
                .iter()
                .find(|entry| entry.ban.playfab_id() == "ABC")
                .unwrap()
                .ban,
            original
        );

        fs::write(&file, &valid).unwrap();
        eventually(|| store.snapshot().unwrap().warnings.is_empty());
        assert_eq!(store.is_banned("DEF", Utc::now()), Ok(false));
    }

    // A fresh change after all repairs still arrives via the same directory watcher.
    fs::write(&file, serde_json::to_vec(&ban("DEF")).unwrap()).unwrap();
    eventually(|| store.is_banned("DEF", Utc::now()) == Ok(true));
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(false));
}

#[test]
fn malformed_lines_do_not_block_ban_or_unban_writes_and_are_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("External.ljson");
    let original = serde_json::to_vec(&ban("ABC")).unwrap();
    fs::write(&file, &original).unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let mut contents = b"{broken\r\n\n".to_vec();
    contents.extend_from_slice(&original);
    contents.extend_from_slice(b"\n\xff\xfe");
    fs::write(&file, &contents).unwrap();
    eventually(|| store.snapshot().unwrap().warnings.len() == 2);
    store.ban(ban("DEF")).unwrap();
    store
        .unban("ABC", Identity::console(), Some("Appeal accepted".into()))
        .unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.snapshot().unwrap().pending, 0);
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(false));
    assert_eq!(store.is_banned("DEF", Utc::now()), Ok(true));
    let saved = files::read(dir.path()).unwrap().files;
    assert_eq!(saved["A.ljson"][0].playfab_id(), "DEF");
    assert_eq!(
        saved["External.ljson"][0]
            .forced_expiration
            .as_ref()
            .unwrap()
            .reason
            .as_deref(),
        Some("Appeal accepted")
    );
    let bytes = fs::read(&file).unwrap();
    assert!(bytes.starts_with(b"{broken\r\n\n"));
    assert!(bytes.ends_with(b"\n\xff\xfe"));
    assert_eq!(store.snapshot().unwrap().warnings.len(), 2);
    let other = BanStore::start(dir.path().into(), "B").unwrap();
    other.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(other.is_banned("ABC", Utc::now()), Ok(false));
    assert_eq!(other.is_banned("DEF", Utc::now()), Ok(true));
}

#[test]
fn appending_to_an_all_malformed_file_keeps_bad_bytes_and_separates_the_new_record() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("A.ljson");
    fs::write(&file, b"{broken\n\xff").unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    store.ban(ban("ABC")).unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert!(fs::read(&file).unwrap().starts_with(b"{broken\n\xff\n"));
    let loaded = files::read(dir.path()).unwrap();
    assert_eq!(loaded.warnings.len(), 2);
    assert_eq!(loaded.files["A.ljson"][0].playfab_id(), "ABC");
}

#[test]
fn malformed_diagnostic_limits_do_not_stop_parsing_later_valid_records() {
    let dir = tempfile::tempdir().unwrap();
    let mut contents = "{broken\n".repeat(1026);
    contents.push_str(&serde_json::to_string(&ban("ABC")).unwrap());
    fs::write(dir.path().join("A.ljson"), contents).unwrap();
    let loaded = files::read(dir.path()).unwrap();
    assert_eq!(loaded.files["A.ljson"][0].playfab_id(), "ABC");
    assert_eq!(loaded.warnings.len(), 1025);
    assert_eq!(
        loaded.warnings.last().unwrap(),
        "2 additional malformed ban-list lines skipped"
    );
}

#[test]
fn malformed_diagnostics_reach_the_reporter_without_repeating_on_every_write() {
    static REPORTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("External.ljson"), "{broken\n").unwrap();
    let store = BanStore::start_with_reporter(dir.path().into(), "A", |message| {
        REPORTED.lock().unwrap().push(message.to_owned());
    })
    .unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    eventually(|| {
        REPORTED
            .lock()
            .unwrap()
            .iter()
            .any(|message| message == "Ban list External.ljson, line 1: invalid JSON record")
    });
    for id in ["ABC", "DEF"] {
        store.ban(ban(id)).unwrap();
        store.flush(Duration::from_secs(3)).unwrap();
    }
    assert_eq!(
        REPORTED
            .lock()
            .unwrap()
            .iter()
            .filter(|message| { message.as_str() == "Ban list External.ljson, line 1: invalid JSON record" })
            .count(),
        1
    );
}

fn ip_ban(address: &str) -> Ban {
    let mut record = ban("ABC");
    record.ban_type = BanType::Ip;
    record.offender.ip_address = Some(address.parse().unwrap());
    record
}

#[test]
fn ip_snapshots_are_audit_only_unless_the_ban_explicitly_targets_ip() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let ip = "192.0.2.1".parse().unwrap();
    let other_ip = "192.0.2.2".parse().unwrap();
    store.ban(ban("ABC")).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    assert_eq!(store.is_ip_banned(ip, Utc::now()), Ok(false));
    assert_eq!(store.is_connection_banned("DEF", ip, Utc::now()), Ok(false));
    store.ban(ip_ban("192.0.2.1")).unwrap();
    assert_eq!(store.is_connection_banned("DEF", ip, Utc::now()), Ok(true));
    assert_eq!(store.is_connection_banned("DEF", other_ip, Utc::now()), Ok(false));
    store
        .unban_ip(ip, Identity::console(), Some("Shared address released".into()))
        .unwrap();
    assert_eq!(store.is_ip_banned(ip, Utc::now()), Ok(false));
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    store.ban(ip_ban("192.0.2.1")).unwrap();
    store.unban("ABC", Identity::console(), None).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(false));
    assert_eq!(store.is_connection_banned("ABC", ip, Utc::now()), Ok(true));
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(false));
    assert_eq!(store.is_ip_banned(ip, Utc::now()), Ok(true));
}

#[test]
fn ip_commands_share_audited_updates_and_survive_restart() {
    for (ban_command, unban_command, address) in [
        (
            "BanByIp 192.0.2.1 12 repeated abuse",
            "UnbanByIp 192.0.2.1 Appeal accepted",
            "192.0.2.1",
        ),
        (
            "banbyip 2001:db8::1 permanent \"repeated abuse\"",
            "unbanbyip 2001:0db8:0:0::1 \"Appeal accepted\"",
            "2001:db8::1",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let a = BanStore::start(dir.path().into(), "A").unwrap();
        let b = BanStore::start(dir.path().into(), "B").unwrap();
        a.flush(Duration::from_secs(3)).unwrap();
        b.flush(Duration::from_secs(3)).unwrap();
        let actor = ban("ABC").banned_by;
        let ip = address.parse().unwrap();
        parse::<BanByIp>(ban_command)
            .unwrap()
            .execute(&a, actor.clone())
            .unwrap();
        assert_eq!(a.is_ip_banned(ip, Utc::now()), Ok(true));
        a.flush(Duration::from_secs(3)).unwrap();
        eventually(|| b.is_connection_banned("DEF", ip, Utc::now()) == Ok(true));
        let saved = files::read(dir.path()).unwrap().files["A.ljson"][0].clone();
        assert_eq!(saved.offender.ip_address, Some(ip));
        assert!(saved.offender.playfab_id.is_none());
        assert_eq!(saved.banned_by, actor);
        assert_eq!(saved.reason.as_deref(), Some("repeated abuse"));
        if address.contains(':') {
            assert!(saved.expiration.is_none());
        } else {
            assert_eq!(saved.expiration, Some(saved.time_of_ban + TimeDelta::hours(12)));
        }
        let details = ban_lists::render::details(&b.snapshot().unwrap().entries, address, Utc::now());
        assert!(details.contains(address));
        assert!(details.contains("Admin IP address"));
        parse::<UnbanByIp>(unban_command)
            .unwrap()
            .execute(&b, actor.clone())
            .unwrap();
        b.flush(Duration::from_secs(3)).unwrap();
        eventually(|| a.is_ip_banned(ip, Utc::now()) == Ok(false));
        drop(a);
        drop(b);
        let restarted = BanStore::start(dir.path().into(), "A").unwrap();
        restarted.flush(Duration::from_secs(3)).unwrap();
        assert_eq!(restarted.is_ip_banned(ip, Utc::now()), Ok(false));
        let snapshot = restarted.snapshot().unwrap();
        let forced = snapshot.entries[0].ban.forced_expiration.as_ref().unwrap();
        assert_eq!(forced.expired_by, actor);
        assert_eq!(forced.reason.as_deref(), Some("Appeal accepted"));
        assert_eq!(snapshot.entries[0].ban.reason.as_deref(), Some("repeated abuse"));
    }
}

#[test]
fn ipv4_mapped_ipv6_is_canonicalized_for_bans_unbans_and_audit() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let mut record = ip_ban("::ffff:c000:201");
    record.banned_by.ip_address = Some("::ffff:192.0.2.2".parse().unwrap());
    store.ban(record).unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    for address in ["192.0.2.1", "::ffff:192.0.2.1", "::ffff:c000:201"] {
        assert_eq!(store.is_ip_banned(address.parse().unwrap(), Utc::now()), Ok(true));
    }
    let snapshot = store.snapshot().unwrap();
    assert_eq!(
        snapshot.entries[0].ban.offender.ip_address.unwrap().to_string(),
        "192.0.2.1"
    );
    assert_eq!(
        snapshot.entries[0].ban.banned_by.ip_address.unwrap().to_string(),
        "192.0.2.2"
    );
    assert!(ban_lists::render::details(&snapshot.entries, "::ffff:c000:201", Utc::now()).contains("192.0.2.1"));
    store
        .unban_ip("::ffff:c000:201".parse().unwrap(), Identity::console(), None)
        .unwrap();
    assert_eq!(store.is_ip_banned("192.0.2.1".parse().unwrap(), Utc::now()), Ok(false));
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.is_ip_banned("192.0.2.1".parse().unwrap(), Utc::now()), Ok(false));
}

#[test]
fn ban_types_serialize_as_account_or_ip() {
    let mut account = serde_json::to_value(ban("ABC")).unwrap();
    assert_eq!(account["ban_type"], "account");
    assert_eq!(serde_json::to_value(ip_ban("192.0.2.1")).unwrap()["ban_type"], "ip");
    account.as_object_mut().unwrap().remove("ban_type");
    assert_eq!(
        serde_json::from_value::<Ban>(account.clone()).unwrap().ban_type,
        BanType::Account
    );
    account["ban_type"] = serde_json::json!("playfab");
    assert!(serde_json::from_value::<Ban>(account).is_err());
}

#[test]
fn history_shows_four_columns_and_all_ban_states_newest_first() {
    let now = Utc::now();
    let mut permanent = ban("ABC");
    permanent.time_of_ban = now - TimeDelta::hours(3);
    permanent.banned_by.name = Some("First moderator".into());
    permanent.reason = None;
    let mut expired = ban("ABC");
    expired.time_of_ban = now - TimeDelta::hours(2);
    expired.expiration = Some(expired.time_of_ban + TimeDelta::hours(1));
    expired.banned_by.name = Some("Second moderator".into());
    expired.reason = Some("Old reason".into());
    let mut unbanned = ban("ABC");
    unbanned.time_of_ban = now - TimeDelta::hours(1);
    unbanned.expiration = Some(unbanned.time_of_ban + TimeDelta::hours(12));
    unbanned.ban_duration = Some("12 hours".into());
    unbanned.banned_by.name = Some("Third moderator".into());
    unbanned.reason = Some("Original\nreason\x1b".into());
    unbanned.forced_expiration = Some(ForcedExpiration {
        expired_by: Identity::console(),
        date: now,
        reason: Some("Appeal accepted".into()),
    });
    let entries = vec![
        files::Entry {
            file: "First.ljson".into(),
            ban: permanent,
        },
        files::Entry {
            file: "Second.ljson".into(),
            ban: expired,
        },
        files::Entry {
            file: "Third.ljson".into(),
            ban: unbanned,
        },
    ];
    let output = ban_lists::render::history(&entries, "abc");
    let lines: Vec<_> = output.lines().collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(
        lines[0].split_whitespace().collect::<Vec<_>>(),
        ["Banned", "by", "Reason", "Date", "Duration"]
    );
    assert!(lines[1].contains("Third moderator"));
    assert!(lines[1].contains("Original reason "));
    assert!(lines[1].contains("12 Hours"));
    assert!(lines[2].contains("Second moderator"));
    assert!(lines[2].contains("1 Hour"));
    assert!(lines[3].contains("First moderator"));
    assert!(lines[3].contains("Permanent"));
    for entry in &entries {
        assert!(output.contains(&entry.ban.time_of_ban.format("%-d %b, %Y").to_string()));
    }
    for private in [
        "ABC",
        "network-at-ban",
        "192.0.2.1",
        "First.ljson",
        "Appeal accepted",
        "\x1b",
    ] {
        assert!(!output.contains(private), "{private}");
    }
    assert_eq!(ban_lists::render::history(&entries, "PLAYER"), output);
    assert_eq!(ban_lists::render::history(&entries, "192.0.2.1"), output);
    assert_eq!(ban_lists::render::history(&entries, "missing"), "No matching bans.");
    assert_eq!(ban_lists::render::history(&entries, ""), "No matching bans.");
}

#[test]
fn history_limits_output_and_reports_truncation() {
    let now = Utc::now();
    let entries: Vec<_> = (0..201)
        .rev()
        .map(|i| {
            let mut record = ban("ABC");
            record.time_of_ban = now - TimeDelta::seconds(i);
            record.reason = Some(format!("reason-{i:03}"));
            files::Entry {
                file: "A.ljson".into(),
                ban: record,
            }
        })
        .collect();
    let output = ban_lists::render::history(&entries, "ABC");
    assert_eq!(output.lines().count(), 202);
    assert!(output.lines().nth(1).unwrap().contains("reason-000"));
    assert!(output.contains("reason-199"));
    assert!(!output.contains("reason-200"));
    assert!(output.ends_with("Showing 200 of 201 matching bans."));
}

#[test_case("banhistory abc"; "PlayFab ID")]
#[test_case("BANHISTORY Player One"; "unquoted name")]
#[test_case(" banhistory   \"Player One\"  "; "quoted name")]
#[test_case("banhistory ::ffff:c000:201"; "mapped IP")]
fn history_command_finds_player(command: &str) {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let mut record = ban("ABC");
    record.offender.name = Some("Player One".into());
    store.ban(record).unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let output = parse::<BanHistory>(command).unwrap().execute(&store).unwrap();
    assert!(output.contains("Moderator"));
    assert!(output.contains("Controlled test"));
}

#[test_case("banhistory"; "missing query")]
#[test_case("banhistory   "; "whitespace only")]
#[test_case("banhistory \"\""; "empty quoted query")]
#[test_case("banhistory \"Player One"; "unclosed quote")]
#[test_case(&format!("banhistory {}", "x".repeat(513)); "oversized query")]
fn history_command_rejects_invalid_query(command: &str) {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert!(parse::<BanHistory>(command).and_then(|args| args.execute(&store)).is_err());
}

#[test]
fn history_command_reports_unknown_player() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(
        parse::<BanHistory>("banhistory unknown")
            .unwrap()
            .execute(&store)
            .unwrap(),
        "No matching bans."
    );
}

#[test]
fn moderation_tables_use_human_dates_and_calendar_durations_without_changing_records() {
    for (start, end, expected) in [
        (
            "2024-01-30T00:00:00Z",
            "2026-04-02T04:00:00Z",
            "2 Years, 2 Months, 3 Days, 4 Hours",
        ),
        ("2026-01-31T00:00:00Z", "2026-02-28T00:00:00Z", "1 Month"),
        ("2024-02-29T00:00:00Z", "2025-02-28T00:00:00Z", "1 Year"),
        ("2026-01-30T00:00:00Z", "2026-01-31T01:00:00Z", "1 Day, 1 Hour"),
        ("2026-01-30T00:00:00Z", "2026-01-30T00:01:30Z", "1 Minute, 30 Seconds"),
        ("2026-01-30T00:00:00Z", "2026-01-30T00:00:00Z", "0 Seconds"),
        ("2026-01-30T00:00:00Z", "2026-01-30T00:00:00.5Z", "Less than 1 Second"),
    ] {
        let mut record = ban("ABC");
        record.time_of_ban = start.parse().unwrap();
        record.expiration = Some(end.parse().unwrap());
        let original = record.clone();
        let entries = vec![files::Entry {
            file: "A.ljson".into(),
            ban: record,
        }];
        let now = "2026-02-15T00:00:00Z".parse().unwrap();
        for output in [
            ban_lists::render::history(&entries, "ABC"),
            ban_lists::render::summary(&entries, now),
            ban_lists::render::details(&entries, "ABC", now),
        ] {
            assert!(output.contains(expected), "{output}");
            assert!(
                output.contains(&original.time_of_ban.format("%-d %b, %Y").to_string()),
                "{output}"
            );
            assert!(!output.contains(start), "{output}");
        }
        assert_eq!(entries[0].ban, original);
    }
}

#[test]
fn recent_dates_and_unban_dates_are_human_readable_and_durations_remain_original() {
    let mut record = ban("ABC");
    record.time_of_ban = "2026-01-30T12:34:56Z".parse().unwrap();
    record.expiration = Some(record.time_of_ban + TimeDelta::hours(12));
    record.ban_duration = Some("12h".into());
    record.forced_expiration = Some(ForcedExpiration {
        expired_by: Identity::console(),
        date: record.time_of_ban + TimeDelta::hours(1),
        reason: None,
    });
    let entries = vec![files::Entry {
        file: "A.ljson".into(),
        ban: record,
    }];
    let now = "2026-02-15T00:00:00Z".parse().unwrap();
    for output in [
        ban_lists::render::history(&entries, "ABC"),
        ban_lists::render::summary(&entries, now),
        ban_lists::render::details(&entries, "ABC", now),
    ] {
        assert!(output.contains("30 Jan, 2026"));
        assert!(output.contains("12 Hours"));
        assert!(!output.contains("12h"));
        assert!(!output.contains("2026-01-30"));
    }
    let mut duration_only = entries.clone();
    duration_only[0].ban.expiration = None;
    assert!(ban_lists::render::history(&duration_only, "ABC").contains("12 Hours"));
    duration_only[0].ban.ban_duration = None;
    assert!(ban_lists::render::history(&duration_only, "ABC").contains("Permanent"));
}

#[test_case("BanByIp"; "missing target")]
#[test_case("BanByIp 192.0.2.1"; "missing duration")]
#[test_case("BanByIp example.test 12"; "hostname")]
#[test_case("BanByIp 192.0.2.0/24 permanent"; "subnet")]
#[test_case("BanByIp 192.0.2.1 0"; "zero hours")]
#[test_case("BanByIp 192.0.2.1 -1"; "negative hours")]
#[test_case("BanByIp 192.0.2.1 1.5"; "fractional hours")]
#[test_case("BanByIp 192.0.2.1 forever"; "unknown duration")]
fn ban_by_ip_rejects_invalid_arguments(command: &str) {
    assert!(parse::<BanByIp>(command).is_err());
}

#[test_case("UnbanByIp 192.0.2.1:7777"; "IPv4 port")]
#[test_case("UnbanByIp [2001:db8::1]:7777"; "IPv6 port")]
#[test_case("UnbanByIp 192.0.2.1 \"unterminated"; "unclosed quote")]
fn unban_by_ip_rejects_invalid_arguments(command: &str) {
    assert!(parse::<UnbanByIp>(command).is_err());
}

#[test]
fn ip_commands_enforce_reason_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert!(parse::<UnbanByIp>(&format!("UnbanByIp 192.0.2.1 {}", "x".repeat(4097))).unwrap().execute(&store, Identity::console()).is_err());
    parse::<BanByIp>(" \t BanByIp  192.0.2.1   permanent ")
        .unwrap()
        .execute(&store, Identity::console())
        .unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert!(store.snapshot().unwrap().entries[0].ban.reason.is_none());
}

#[test]
fn ip_records_require_an_address_and_bad_ip_lines_do_not_hide_valid_neighbors() {
    let mut record = ip_ban("192.0.2.1");
    record.offender.ip_address = None;
    assert!(record.normalize().is_err());
    let mut bad = serde_json::to_value(ip_ban("192.0.2.1")).unwrap();
    bad["offender"]["ip_address"] = serde_json::json!("not-an-ip");
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("A.ljson"),
        format!(
            "{}\n{}\n{}",
            serde_json::to_string(&ban("ABC")).unwrap(),
            bad,
            serde_json::to_string(&ip_ban("2001:db8::1")).unwrap()
        ),
    )
    .unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    assert_eq!(store.snapshot().unwrap().warnings.len(), 1);
    assert_eq!(store.is_banned("ABC", Utc::now()), Ok(true));
    assert_eq!(store.is_ip_banned("2001:db8::1".parse().unwrap(), Utc::now()), Ok(true));
    assert_eq!(store.is_ip_banned("192.0.2.1".parse().unwrap(), Utc::now()), Ok(false));
}
