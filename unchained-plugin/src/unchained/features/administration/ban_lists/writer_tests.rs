use super::super::model::{BanKey, Change};
use super::*;
use std::path::Path;
use test_case::test_case;

fn unban(date: DateTime<Utc>) -> Change {
    Change::Unban {
        key: BanKey::playfab("ABC").unwrap(),
        forced_expiration: ForcedExpiration {
            expired_by: Identity::console(),
            date,
            reason: Some("Appeal approved".into()),
        },
    }
}

fn update(path: &Path, changes: &[Change]) -> Vec<Ban> {
    let store = open(path.to_owned(), Duration::from_secs(300)).unwrap();
    for change in changes {
        store.queue(change.clone()).unwrap();
    }
    store.flush(WAIT).unwrap();
    store.snapshot().unwrap()
}

fn account_ban(id: &str) -> Ban {
    let mut record = ban();
    record.offender.playfab_id = Some(id.into());
    record
}

fn archived(path: &Path) -> Vec<Ban> {
    serde_jsonlines::json_lines(path.with_extension("archive.jsonl"))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test_case(true; "entry count")]
#[test_case(false; "file size")]
fn capacity_rotates_only_expired_bans_before_inserting(count_limit: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("custom.jsonl");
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
    let mut options = super::super::jsonl::CollectionOptions::default();
    if count_limit {
        options.max_entries = 4;
    } else {
        options.max_file_bytes = fs::metadata(&path).unwrap().len();
    }
    let store = super::super::open_with_options(path.clone(), options).unwrap();
    store.ban(account_ban("003")).unwrap();
    store.flush(WAIT).unwrap();
    assert_eq!(archived(&path), [expired, forced]);
    assert_eq!(store.snapshot().unwrap(), [ban(), future, account_ban("003")]);
}

#[test]
fn full_list_without_expired_bans_archives_first_thousand() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    write_json_lines(&path, std::iter::repeat_n(ban(), 1000).chain([account_ban("DEF")])).unwrap();
    let options = super::super::jsonl::CollectionOptions {
        max_entries: 1001,
        ..Default::default()
    };
    let store = super::super::open_with_options(path.clone(), options).unwrap();
    store.ban(account_ban("001")).unwrap();
    store.flush(WAIT).unwrap();
    assert_eq!(archived(&path), vec![ban(); 1000]);
    assert_eq!(store.snapshot().unwrap(), [account_ban("DEF"), account_ban("001")]);
}

#[test]
fn oversized_ban_is_rejected_without_archiving() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    write_json_lines(&path, [ban()]).unwrap();
    let options = super::super::jsonl::CollectionOptions {
        max_line_bytes: fs::metadata(&path).unwrap().len() - 1,
        max_entries: 1,
        ..Default::default()
    };
    let store = super::super::open_with_options(path.clone(), options).unwrap();
    let mut oversized = account_ban("DEF");
    oversized.reason = Some("x".repeat(1024));
    assert!(store.ban(oversized).unwrap_err().contains("record exceeds size limit"));
    store.flush(WAIT).unwrap();
    assert!(!path.with_extension("archive.jsonl").exists());
    assert_eq!(store.snapshot().unwrap(), [ban()]);
}

#[test]
fn unban_only_rewrites_matching_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let mut other = ban();
    other.offender.playfab_id = Some("DEF".into());
    let untouched = format!("  {}  ", serde_json::to_string(&other).unwrap());
    fs::write(
        &path,
        [
            super::super::jsonl::CollectionOptions::default()
                .encode(&ban())
                .unwrap(),
            untouched.as_bytes().to_vec(),
        ]
        .concat(),
    )
    .unwrap();
    let result = update(&path, &[unban(ban().time_of_ban)]);
    assert!(result[0].forced_expiration.is_some());
    assert!(fs::read(path).unwrap().ends_with(untouched.as_bytes()));
}

#[test_case(-1, false; "later ban survives")]
#[test_case(0, true; "same time")]
#[test_case(1, true; "earlier ban expires")]
fn unban_applies_only_to_records_at_or_before_its_time(hours: i64, expired: bool) {
    let record = ban();
    let created = record.time_of_ban;
    let mut record = record;
    let Change::Unban { key, forced_expiration } = unban(created + TimeDelta::hours(hours)) else {
        unreachable!()
    };
    assert_eq!(record.expire_if_matching(&key, &forced_expiration), expired);
}

#[test]
fn retrying_a_saved_ban_does_not_resurrect_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let store = open(path.clone(), Duration::from_secs(300)).unwrap();
    store.ban(ban()).unwrap();
    store.flush(WAIT).unwrap();
    store
        .unban_key(BanKey::playfab("ABC").unwrap(), Identity::console(), None)
        .unwrap();
    store.flush(WAIT).unwrap();
    store.ban(ban()).unwrap();
    store.flush(WAIT).unwrap();
    let entries = update(&path, &[]);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].forced_expiration.is_some());
}

#[test]
fn writer_lock_blocks_changes_but_not_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    update(&path, &[Change::Ban(ban())]);
    let store = open(path.clone(), Duration::from_secs(300)).unwrap();
    store.flush(WAIT).unwrap();
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(path.with_added_extension("lock"))
        .unwrap();
    lock.try_lock().unwrap();
    store
        .unban_key(BanKey::playfab("ABC").unwrap(), Identity::console(), None)
        .unwrap();
    assert!(store.flush(Duration::from_millis(200)).is_err());
    assert_eq!(is_banned(&store, "DEF", Utc::now()), Ok(false));
    assert_eq!(is_banned(&store, "ABC", Utc::now()), Ok(true));
    drop(lock);
    store.flush(WAIT).unwrap();
    assert_eq!(is_banned(&store, "ABC", Utc::now()), Ok(false));
}

#[test]
fn shutdown_persists_a_queued_ban() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let store = open(path.clone(), Duration::from_secs(300)).unwrap();
    store.ban(ban()).unwrap();
    drop(store);
    assert_eq!(update(&path, &[]), [ban()]);
}

#[test]
fn write_failure_does_not_block_admission_or_later_commands() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let lock = path.with_added_extension("lock");
    fs::create_dir(&lock).unwrap(); // readable list, unusable writer lock
    let store = open(path, Duration::from_secs(300)).unwrap();
    store.ban(ban()).unwrap();
    assert!(store.flush(WAIT).is_err());
    assert_eq!(is_banned(&store, "ABC", Utc::now()), Ok(false));
    fs::remove_dir(lock).unwrap();
    store.ban(ban()).unwrap();
    store.flush(WAIT).unwrap();
    assert_eq!(is_banned(&store, "ABC", Utc::now()), Ok(true));
}

// Linux reports an edit through a hard link under that link's name. Use it to
// repair the file without notifying the filename watch.
#[cfg(target_os = "linux")]
#[test]
fn local_queue_wakes_do_not_retry_a_malformed_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let alias = dir.path().join("unwatched");
    fs::write(&path, b"broken\n").unwrap();
    fs::hard_link(&path, &alias).unwrap();
    let store = open(path.clone(), Duration::from_secs(300)).unwrap();
    eventually(|| is_banned(&store, "ABC", Utc::now()).is_err_and(|e| e.contains("invalid JSON")));
    let line = super::super::jsonl::CollectionOptions::default()
        .encode(&ban())
        .unwrap();
    fs::write(alias, &line).unwrap();
    store.ban(ban()).unwrap();
    assert!(store.flush(Duration::from_millis(250)).is_err());
    fs::write(path, line).unwrap();
    store.flush(WAIT).unwrap();
}

#[test]
fn concurrent_writes_preserve_both_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    let a = open(path.clone(), Duration::from_secs(300)).unwrap();
    let b = open(path.clone(), Duration::from_secs(300)).unwrap();
    let mut other = ban();
    other.offender.playfab_id = Some("DEF".into());
    a.ban(ban()).unwrap();
    b.ban(other).unwrap();
    a.flush(WAIT).unwrap();
    b.flush(WAIT).unwrap();
    assert_eq!(update(&path, &[]).len(), 2);
}
