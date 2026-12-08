use super::super::{jsonl::CollectionOptions, model::BanKey};
use super::*;
use test_case::test_case;

fn account_ban(id: &str) -> Ban {
    let mut record = ban();
    record.offender.playfab_id = Some(id.into());
    record
}

#[test_case(true, "custom.jsonl", "custom.jsonl.custom.archive.jsonl"; "entry count")]
#[test_case(false, "custom.json", "custom.json.custom.archive.jsonl"; "file size")]
fn archives_expired_bans_before_live_bans(count_limit: bool, filename: &str, archive: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(filename);
    let mut expired = account_ban("DEF");
    expired.expiration = Some(expired.time_of_ban);
    let mut forced = account_ban("001");
    forced.forced_expiration = Some(ForcedExpiration {
        date: forced.time_of_ban,
        expired_by: Identity::console(),
        reason: None,
    });
    let mut future = account_ban("002");
    future.time_of_ban = Utc::now() + TimeDelta::days(1);
    write_json_lines(&path, [&ban(), &expired, &forced, &future]).unwrap();
    let options = if count_limit {
        CollectionOptions {
            max_entries: 4,
            ..Default::default()
        }
    } else {
        CollectionOptions {
            max_file_bytes: fs::metadata(&path).unwrap().len(),
            ..Default::default()
        }
    };
    let manager = BanManager::open_with_options(path.clone(), options).unwrap();
    manager.ban(account_ban("003")).unwrap();
    manager.flush(WAIT).unwrap();
    let archived: Vec<Ban> = serde_jsonlines::json_lines(dir.path().join(archive))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(archived, [expired, forced]);
    assert_eq!(manager.snapshot().unwrap(), [ban(), future, account_ban("003")]);
}

#[test]
fn default_and_extensionless_custom_lists_archive_separately() {
    let dir = tempfile::tempdir().unwrap();
    let lists = [
        (NAME, "ban-list.archive.jsonl", "DEF"),
        ("ban-list", "ban-list.custom.archive.jsonl", "001"),
    ]
    .map(|(filename, archive, id)| {
        let path = dir.path().join(filename);
        let mut expired = account_ban(id);
        expired.expiration = Some(expired.time_of_ban);
        write_json_lines(&path, [&expired]).unwrap();
        let options = CollectionOptions {
            max_entries: 1,
            ..Default::default()
        };
        (BanManager::open_with_options(path, options).unwrap(), archive, expired)
    });

    for (manager, _, _) in &lists {
        manager.ban(ban()).unwrap();
        manager.flush(WAIT).unwrap();
    }
    for (_, archive, expired) in lists {
        let archived: Vec<Ban> = serde_jsonlines::json_lines(dir.path().join(archive))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(archived, [expired], "{archive}");
    }
}

#[test_case("ban-list.archive.jsonl", ".archive.jsonl"; "default archive")]
#[test_case("custom.jsonl.custom.Archive.JSONL", ".archive.jsonl"; "custom archive with mixed case")]
#[test_case("custom.jsonl.lock", ".lock"; "lock sidecar")]
#[test_case("custom.jsonl.LoCk", ".lock"; "lock sidecar with mixed case")]
#[test_case(".lock", ".lock"; "whole lock filename")]
#[test_case(".LoCk", ".lock"; "whole lock filename with mixed case")]
fn rejects_reserved_filename_as_active_list(filename: &str, reserved_suffix: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(filename);
    let error = BanManager::open(path, Duration::from_secs(300))
        .err()
        .expect("reserved filename");
    assert_eq!(
        error,
        format!("Active ban-list filenames must not end in {reserved_suffix}")
    );
}

#[test]
fn queued_ban_is_enforced_until_queued_unban_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let manager = BanManager::open(path.clone(), Duration::from_secs(300)).unwrap();
    manager.flush(WAIT).unwrap();
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_added_extension("lock"))
        .unwrap();
    lock.try_lock().unwrap();
    manager.ban(ban()).unwrap();
    let mut retry = ban();
    retry.ban_type = BanType::Ip;
    retry.reason = Some("Updated audit note".into());
    let other_ip = "192.0.2.99".parse().unwrap();
    retry.offender.ip_address = Some(other_ip);
    manager.ban(retry.clone()).unwrap();
    assert_eq!(manager.denial_message(None, other_ip, Utc::now()), Ok(None));
    manager
        .unban_key(BanKey::playfab("ABC").unwrap(), Identity::console(), None)
        .unwrap();
    assert_eq!(is_banned(&manager, "ABC", Utc::now()), Ok(true));
    lock.unlock().unwrap();
    manager.flush(WAIT).unwrap();
    assert_eq!(is_banned(&manager, "ABC", Utc::now()), Ok(false));
    assert!(manager.snapshot().unwrap()[0].forced_expiration.is_some());
    // Flush can report completion just before the worker drops its lock.
    lock.lock().unwrap();
    manager.ban(retry).unwrap();
    assert_eq!(manager.denial_message(None, other_ip, Utc::now()), Ok(None));
    drop(lock);
    manager.flush(WAIT).unwrap();
    assert_eq!(is_banned(&manager, "ABC", Utc::now()), Ok(false));
    assert_eq!(manager.snapshot().unwrap().len(), 1);
}

#[test]
fn ip_only_event_uses_canonical_ip_and_ban_time() {
    let mut original = ban();
    original.ban_type = BanType::Ip;
    original.offender.playfab_id = None;
    let (_dir, manager) = state_with([original.clone()]);
    let mut retry = original.clone();
    retry.offender.ip_address = Some("::ffff:192.0.2.1".parse().unwrap());
    retry.banned_by = Identity::console();
    manager.ban(retry).unwrap();
    let mut later = original.clone();
    later.time_of_ban += TimeDelta::seconds(1);
    manager.ban(later.clone()).unwrap();
    let mut different_ip = original.clone();
    different_ip.offender.ip_address = Some("192.0.2.2".parse().unwrap());
    manager.ban(different_ip.clone()).unwrap();
    manager.flush(WAIT).unwrap();
    assert_eq!(manager.snapshot().unwrap(), [original, later, different_ip]);
}

#[test_case(BanType::Account, BanType::Ip; "PlayFab audit identity is not unbanned")]
#[test_case(BanType::Ip, BanType::Account; "IP audit identity is not unbanned")]
fn unban_only_changes_active_bans_for_the_enforcement_target(target: BanType, audit: BanType) {
    let mut matching = ban();
    matching.ban_type = target;
    let mut audit_match = matching.clone();
    audit_match.ban_type = audit;
    let mut future = matching.clone();
    future.time_of_ban = Utc::now() + TimeDelta::days(1);
    let key = match target {
        BanType::Account => BanKey::playfab("abc").unwrap(),
        BanType::Ip => BanKey::ip("::ffff:192.0.2.1".parse().unwrap()),
    };
    let (_dir, manager) = state_with([matching, audit_match.clone(), future.clone()]);

    manager.unban_key(key, Identity::console(), None).unwrap();
    manager.flush(WAIT).unwrap();

    let saved = manager.snapshot().unwrap();
    assert!(saved[0].forced_expiration.is_some());
    assert_eq!(saved[1..], [audit_match, future]);
}

#[test]
fn shutdown_persists_a_queued_ban() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let manager = BanManager::open(path.clone(), Duration::from_secs(300)).unwrap();
    manager.ban(ban()).unwrap();
    drop(manager);
    let saved: Vec<Ban> = serde_jsonlines::json_lines(path)
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(saved, [ban()]);
}
