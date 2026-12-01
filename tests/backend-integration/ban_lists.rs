#[path = "../../unchained-plugin/src/unchained/features/ban_lists/mod.rs"]
mod ban_lists;

use ban_lists::{
    files,
    model::{Ban, ForcedExpiration, Identity},
    BanStore,
};
use chrono::{TimeDelta, Utc};
use std::{
    fs, thread,
    time::{Duration, Instant},
};

fn ban(id: &str) -> Ban {
    Ban {
        offender: Identity {
            name: Some("Player".into()),
            playfab_id: Some(id.into()),
            network_id: Some("network-at-ban".into()),
        },
        banned_by: Identity {
            name: Some("Moderator".into()),
            playfab_id: Some("DEF".into()),
            network_id: Some("moderator-network".into()),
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
    assert_eq!(files::read(dir.path()).unwrap().len(), 4);
}

#[test]
fn malformed_files_fail_closed_and_recover_on_repair() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("External.ljson"), "{invalid\n").unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    eventually(|| store.snapshot().unwrap().error.is_some());
    assert!(store.is_banned("ABC", Utc::now()).is_err());
    fs::write(
        dir.path().join("External.ljson"),
        format!("{}\n", serde_json::to_string(&ban("ABC")).unwrap()),
    )
    .unwrap();
    eventually(|| store.is_banned("ABC", Utc::now()) == Ok(true));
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
    assert_eq!(files::read(dir.path()).unwrap()["Shared.ljson"].len(), 2);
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
            playfab_id: "ABC".into(),
            forced_expiration: ForcedExpiration {
                expired_by: Identity::console(),
                date: Utc::now(),
                reason: None,
            },
        }],
    )
    .unwrap();
    let entries = files::update(dir.path(), "A.ljson", &[change]).unwrap();
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].ban.is_active(Utc::now()));
}

#[test]
fn corruption_keeps_last_snapshot_and_blocks_all_admission_until_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.ban(ban("ABC")).unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let file = dir.path().join("A.ljson");
    let original = fs::read(&file).unwrap();
    fs::write(&file, "broken\n").unwrap();
    eventually(|| store.snapshot().unwrap().error.is_some());
    assert_eq!(store.snapshot().unwrap().entries.len(), 1);
    assert!(store.is_banned("DEF", Utc::now()).is_err());
    fs::write(&file, original).unwrap();
    eventually(|| store.is_banned("DEF", Utc::now()) == Ok(false));
}

#[test]
fn drop_drains_queued_writes_even_during_brief_lock_contention() {
    let dir = tempfile::tempdir().unwrap();
    let store = BanStore::start(dir.path().into(), "A").unwrap();
    store.flush(Duration::from_secs(3)).unwrap();
    let lock = files::lock(dir.path()).unwrap();
    store.ban(ban("ABC")).unwrap();
    thread::scope(|scope| {
        let dropped = scope.spawn(move || drop(store));
        thread::sleep(Duration::from_millis(150));
        drop(lock);
        dropped.join().unwrap();
    });
    assert_eq!(files::read(dir.path()).unwrap()["A.ljson"].len(), 1);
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
    };
    let a = BanStore::start(dir.path().into(), "A").unwrap();
    let b = BanStore::start(dir.path().into(), "B").unwrap();
    a.flush(Duration::from_secs(3)).unwrap();
    b.flush(Duration::from_secs(3)).unwrap();
    a.unban("abc", actor, Some("Appeal accepted".into())).unwrap();
    assert_eq!(a.is_banned("ABC", Utc::now()), Ok(false));
    a.flush(Duration::from_secs(3)).unwrap();
    eventually(|| b.is_banned("ABC", Utc::now()) == Ok(false));
    let records = files::read(dir.path()).unwrap();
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
    assert_eq!(files::read(dir.path()).unwrap()["External.ljson"][0], edited);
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
            playfab_id: "ABC".into(),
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
    assert!(files::read(dir.path()).unwrap()["B.ljson"][0]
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
