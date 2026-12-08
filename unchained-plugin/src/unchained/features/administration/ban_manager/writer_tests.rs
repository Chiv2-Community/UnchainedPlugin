use super::super::{archive_path, jsonl::CollectionOptions, model::BanKey};
use super::*;
use test_case::test_case;

fn account_ban(id: &str) -> Ban {
    let mut record = ban();
    record.offender.playfab_id = Some(id.into());
    record
}

#[test]
fn archives_naturally_and_forcibly_expired_bans() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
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
    let options = CollectionOptions {
        max_entries: 4,
        ..Default::default()
    };
    let manager = BanManager::open_with_options(path, options).unwrap();
    manager.ban(account_ban("003")).unwrap();
    manager.flush(WAIT).unwrap();
    let archived: Vec<Ban> = serde_jsonlines::json_lines(dir.path().join("ban-list.archive.jsonl"))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(archived, [expired, forced]);
    assert_eq!(manager.snapshot().unwrap(), [ban(), future, account_ban("003")]);
}

#[test_case("ban-list", "ban-list.custom.archive.jsonl"; "extensionless custom list")]
#[test_case("custom.jsonl", "custom.jsonl.custom.archive.jsonl"; "custom extension is preserved")]
fn archive_name(filename: &str, expected: &str) {
    let parent = std::path::Path::new("bans");
    assert_eq!(archive_path(&parent.join(filename)).unwrap(), parent.join(expected));
}

#[test_case("ban-list.archive.jsonl", ".archive.jsonl"; "default archive")]
#[test_case("custom.jsonl.custom.Archive.JSONL", ".archive.jsonl"; "custom archive with mixed case")]
#[test_case("custom.jsonl.LoCk", ".lock"; "lock sidecar with mixed case")]
#[test_case(".lock", ".lock"; "whole lock filename")]
fn rejects_reserved_filename_as_active_list(filename: &str, reserved_suffix: &str) {
    let error = archive_path(std::path::Path::new(filename)).unwrap_err();
    assert_eq!(
        error,
        format!("Active ban-list filenames must not end in {reserved_suffix}")
    );
}

// Hold the same sidecar lock as another host so admission sees the queued writes.
fn hold_writer(dir: &tempfile::TempDir) -> fs::File {
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.path().join(NAME).with_added_extension("lock"))
        .unwrap();
    lock.lock().unwrap();
    lock
}

#[test]
fn queued_ban_is_enforced_until_queued_unban_is_saved() {
    let (dir, manager) = state_with([]);
    let lock = hold_writer(&dir);
    let account = BanKey::playfab("ABC").unwrap();
    manager.ban(ban()).unwrap();
    manager.unban_key(account.clone(), Identity::console(), None).unwrap();
    assert_eq!(manager.is_banned(&account, Utc::now()), Ok(true));
    drop(lock);
    manager.flush(WAIT).unwrap();
    assert_eq!(manager.is_banned(&account, Utc::now()), Ok(false));
}

#[test]
fn pending_retry_cannot_change_a_queued_bans_target() {
    let (dir, manager) = state_with([]);
    let _lock = hold_writer(&dir);
    manager.ban(ban()).unwrap();
    assert_retry_does_not_ban_ip(&manager);
}

#[test]
fn pending_retry_cannot_reactivate_a_saved_unban() {
    let mut saved = ban();
    saved.forced_expiration = Some(ForcedExpiration {
        date: saved.time_of_ban,
        expired_by: Identity::console(),
        reason: None,
    });
    let (dir, manager) = state_with([saved]);
    let _lock = hold_writer(&dir);
    assert_retry_does_not_ban_ip(&manager);
}

fn assert_retry_does_not_ban_ip(manager: &BanManager) {
    let mut retry = ban();
    retry.ban_type = BanType::Ip;
    retry.reason = Some("Updated audit note".into());
    let other_ip = "192.0.2.99".parse().unwrap();
    retry.offender.ip_address = Some(other_ip);
    manager.ban(retry).unwrap();
    assert_eq!(manager.is_banned(&BanKey::ip(other_ip), Utc::now()), Ok(false));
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
