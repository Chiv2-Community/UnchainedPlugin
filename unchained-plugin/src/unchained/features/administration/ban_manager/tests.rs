use super::{
    model::{Ban, BanType, ForcedExpiration, Identity},
    render, BanKey, BanManager, NAME,
};
use chrono::{DateTime, TimeDelta, Utc};
use serde_jsonlines::{append_json_lines, write_json_lines};
use std::{
    fs, thread,
    time::{Duration, Instant},
};
use test_case::test_case;

const WAIT: Duration = Duration::from_secs(3);

fn time(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

fn ban() -> Ban {
    Ban {
        ban_type: BanType::Account,
        offender: Identity {
            name: Some("Player One".into()),
            playfab_id: Some("ABC".into()),
            ip_address: Some("192.0.2.1".parse().unwrap()),
            ..Identity::default()
        },
        banned_by: Identity {
            name: Some("Server Console".into()),
            ..Identity::default()
        },
        reason: Some("Rule violation".into()),
        expiration: None,
        time_of_ban: time("2026-01-30T00:00:00Z"),
        ban_duration: None,
        forced_expiration: None,
    }
}

#[test_case(None, None, "Server Console."; "console without reason")]
#[test_case(Some("Moderator"), Some("Rule\nviolation"), "Moderator (DEF): Rule violation."; "moderator with reason")]
fn formats_ban_addition(admin: Option<&str>, reason: Option<&str>, ending: &str) {
    let mut record = ban();
    record.ban_duration = Some("12 hours".into());
    record.reason = reason.map(str::to_owned);
    record.normalize().unwrap();
    if let Some(name) = admin {
        record.banned_by = Identity {
            name: Some(name.into()),
            playfab_id: Some("DEF".into()),
            ..Identity::default()
        };
    }
    assert_eq!(
        render::ban_added(&record),
        format!("User Player One (ABC) banned for 12h by {ending}")
    );
}

#[test]
fn appended_ban_is_enforced_alongside_existing_bans() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    write_json_lines(&path, [ban()]).unwrap();
    let manager = BanManager::open(path.clone(), Duration::from_secs(300)).unwrap();
    let abc = BanKey::playfab("ABC").unwrap();
    let def = BanKey::playfab("DEF").unwrap();
    eventually(|| manager.is_banned(&abc, Utc::now()) == Ok(true));
    let mut next = ban();
    next.offender.playfab_id = Some("DEF".into());
    append_json_lines(&path, [&next]).unwrap();
    eventually(|| manager.is_banned(&def, Utc::now()) == Ok(true));
    assert_eq!(manager.is_banned(&abc, Utc::now()), Ok(true));
}

#[test]
fn startup_counts_distinct_accounts_then_ip_only_offenders() {
    let first = ban();
    let mut second = first.clone();
    second.offender.playfab_id = Some("DEF".into());
    let mut anonymous = first.clone();
    anonymous.ban_type = BanType::Ip;
    anonymous.offender.playfab_id = None;
    let mut mapped = anonymous.clone();
    mapped.offender.ip_address = Some("::ffff:192.0.2.1".parse().unwrap());
    assert_eq!(
        super::unique_player_count([&first, &second, &first, &anonymous, &mapped].into_iter()),
        3
    );
}

#[test]
fn ip_only_event_key_uses_canonical_address_and_creation_time() {
    let mut record = ban();
    record.ban_type = BanType::Ip;
    record.offender.playfab_id = None;
    record.offender.ip_address = Some("::ffff:192.0.2.1".parse().unwrap());
    assert_eq!(
        record.record_id(),
        (super::BanKey::Ip("192.0.2.1".parse().unwrap()), record.time_of_ban)
    );
}

fn eventually(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !predicate() {
        assert!(Instant::now() < deadline, "ban-list watcher did not converge");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test_case(None, Ok(None); "permanent")]
#[test_case(Some("12 hours"), Ok(Some(12)); "timed")]
#[test_case(Some("invalid"), Err("invalid ban duration"); "invalid")]
fn normalizes_duration(text: Option<&str>, expected: Result<Option<i64>, &str>) {
    let mut record = ban();
    record.ban_duration = text.map(str::to_owned);
    let created = record.time_of_ban;
    let expiry = record
        .normalize()
        .map(|()| record.expiration.map(|end| (end - created).num_hours()));
    assert_eq!(expiry, expected);
}

#[test_case(1, 2, 1; "forced expiry cannot extend ban")]
#[test_case(2, 1, 1; "forced expiry shortens ban")]
fn earliest_expiration_wins(natural: i64, forced: i64, effective: i64) {
    let mut record = ban();
    let created = record.time_of_ban;
    let after = |hours| created + TimeDelta::hours(hours);
    record.expiration = Some(after(natural));
    record.forced_expiration = Some(ForcedExpiration {
        date: after(forced),
        expired_by: Identity::default(),
        reason: None,
    });
    let end = after(effective);
    assert!(record.is_active(end - TimeDelta::seconds(1)));
    assert!(!record.is_active(end));
}

#[test_case(BanType::Account, "offender PlayFab ID is required"; "account")]
#[test_case(BanType::Ip, "offender IP address is required"; "ip")]
fn rejects_missing_target(kind: BanType, error: &str) {
    let mut record = ban();
    record.ban_type = kind;
    record.offender = Identity::default();
    assert_eq!(record.normalize(), Err(error));
}

#[test]
fn legacy_record_defaults_to_account_ban() {
    let mut legacy = serde_json::to_value(ban()).unwrap();
    legacy.as_object_mut().unwrap().remove("ban_type");
    assert_eq!(
        serde_json::from_value::<Ban>(legacy).unwrap().ban_type,
        BanType::Account
    );
}

#[test_case(-1, None, Err("forced expiration precedes ban creation"); "early date")]
#[test_case(0, Some("not-an-id"), Err("invalid PlayFab ID"); "invalid actor")]
#[test_case(0, Some("ABC"), Ok(()); "valid audit data")]
fn validates_forced_expiration(hours: i64, actor: Option<&str>, expected: Result<(), &str>) {
    let mut record = ban();
    record.forced_expiration = Some(ForcedExpiration {
        date: record.time_of_ban + TimeDelta::hours(hours),
        expired_by: Identity {
            playfab_id: actor.map(str::to_owned),
            ..Identity::default()
        },
        reason: None,
    });
    assert_eq!(record.normalize(), expected);
}

#[test]
fn bad_record_blocks_admission_until_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    write_json_lines(&path, [ban()]).unwrap();
    let manager = BanManager::open(path.clone(), Duration::from_secs(300)).unwrap();
    let abc = BanKey::playfab("ABC").unwrap();
    let def = BanKey::playfab("DEF").unwrap();
    eventually(|| manager.is_banned(&abc, Utc::now()) == Ok(true));
    // A valid first record must not make a partially malformed snapshot usable.
    let bad = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    fs::write(
        bad.path(),
        format!("{}\n{{broken\n", serde_json::to_string(&ban()).unwrap()),
    )
    .unwrap();
    bad.persist(&path).unwrap();
    eventually(|| manager.is_banned(&def, Utc::now()).is_err_and(|e| e.contains("line 2")));
    let repaired = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    write_json_lines(repaired.path(), [ban()]).unwrap();
    repaired.persist(path).unwrap();
    eventually(|| manager.is_banned(&def, Utc::now()) == Ok(false));
    assert_eq!(manager.is_banned(&abc, Utc::now()), Ok(true));
}

fn state_with(bans: impl IntoIterator<Item = Ban>) -> (tempfile::TempDir, BanManager) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NAME);
    write_json_lines(&path, bans).unwrap();
    let manager = BanManager::open(path, Duration::from_secs(300)).unwrap();
    manager.flush(WAIT).unwrap();
    (dir, manager)
}

#[test_case(Some("abc"), "192.0.2.1", Some("Account ban"); "account takes precedence")]
#[test_case(Some("DEF"), "192.0.2.1", Some("IP ban"); "IP fallback")]
#[test_case(None, "::ffff:192.0.2.1", Some("IP ban"); "mapped peer IP without account")]
#[test_case(None, "192.0.2.9", None; "account ban does not enforce audit IP")]
#[test_case(Some("DEF"), "192.0.2.8", None; "IP ban does not enforce audit account")]
fn returns_only_the_enforced_ban_reason(account: Option<&str>, ip: &str, expected: Option<&str>) {
    let mut account_ban = ban();
    account_ban.offender.ip_address = Some("192.0.2.9".parse().unwrap());
    account_ban.reason = Some("Account ban".into());
    let mut ip_ban = ban();
    ip_ban.offender.playfab_id = Some("DEF".into());
    ip_ban.ban_type = BanType::Ip;
    ip_ban.reason = Some("IP ban".into());
    let (_dir, state) = state_with([account_ban, ip_ban]);

    let matched = state.denial_message(account, ip.parse().unwrap(), Utc::now()).unwrap();
    assert_eq!(
        matched,
        expected.map(|reason| format!("You are banned from this server. Reason: {reason}"))
    );
}

#[test]
fn keyed_history_uses_file_order_but_latest_uses_creation_time() {
    let mut latest = ban();
    latest.time_of_ban += TimeDelta::hours(1);
    latest.expiration = Some(latest.time_of_ban);
    let mut audit = ban();
    audit.ban_type = BanType::Ip;
    let (_dir, manager) = state_with([latest.clone(), audit, ban()]);
    let key = BanKey::playfab("abc").unwrap();
    assert_eq!(manager.get_bans(&key).unwrap(), [latest.clone(), ban()]);
    assert_eq!(manager.get_latest_ban(&key).unwrap(), Some(latest));

    let missing = BanKey::playfab("DEF").unwrap();
    assert!(manager.get_bans(&missing).unwrap().is_empty());
    assert_eq!(manager.get_latest_ban(&missing).unwrap(), None);
}

#[test]
fn newest_active_ban_wins_even_if_an_older_record_comes_last() {
    let mut newest = ban();
    newest.time_of_ban += TimeDelta::hours(1);
    newest.reason = Some("Newer reason".into());
    let now = newest.time_of_ban;
    let mut inactive = newest.clone();
    inactive.time_of_ban += TimeDelta::hours(1);
    inactive.reason = Some("Future reason".into());
    let (_dir, state) = state_with([newest, inactive, ban()]);
    assert_eq!(
        state
            .denial_message(Some("ABC"), "192.0.2.1".parse().unwrap(), now)
            .unwrap()
            .as_deref(),
        Some("You are banned from this server. Reason: Newer reason")
    );
}

#[test_case(None, "You are banned from this server."; "no reason")]
#[test_case(Some(" \0\n"), "You are banned from this server."; "blank reason")]
#[test_case(Some("Rule violation"), "You are banned from this server. Reason: Rule violation"; "reason")]
#[test_case(Some("Rule\nviolation\0"), "You are banned from this server. Reason: Rule violation"; "control characters")]
fn displays_ban_reason(reason: Option<&str>, expected: &str) {
    assert_eq!(render::denial_message(reason), expected);
}

#[test_case("abc", true; "account")]
#[test_case("PLAYER ONE", true; "name")]
#[test_case("::ffff:192.0.2.1", true; "mapped ip")]
#[test_case("Player", false; "partial name")]
fn history_matches_exact_targets(query: &str, found: bool) {
    let entries = [ban()];
    let report = render::select(entries.iter(), Some(query));
    assert_eq!(render::history(&report).contains("Rule violation"), found);
}

#[test_case(None, "Permanent"; "permanent")]
#[test_case(Some("2026-02-28T00:00:00Z"), "29days"; "elapsed days")]
#[test_case(Some("2026-01-30T12:00:00Z"), "12h"; "hours")]
fn history_displays_natural_duration(end: Option<&str>, expected: &str) {
    let mut record = ban();
    record.expiration = end.map(time);
    let report = render::select([&record].into_iter(), Some("ABC"));
    assert!(render::history(&report).contains(expected));
}

#[test]
fn history_escapes_control_characters() {
    let mut record = ban();
    record.reason = Some("\x1b[31mreason\ttext".into());
    let report = render::select([&record].into_iter(), Some("ABC"));
    let output = render::history(&report);
    assert!(!output.contains(['\x1b', '\t']));
}

#[test_case(200, false; "at output limit")]
#[test_case(201, true; "over output limit")]
fn history_reports_truncation(count: usize, truncated: bool) {
    let mut entries = vec![ban(); count];
    entries[0].reason = Some("First in file".into());
    entries[199].reason = Some("Last tied record".into());
    let newest = entries.last_mut().unwrap();
    newest.time_of_ban += TimeDelta::hours(1);
    newest.reason = Some("Newest record".into());
    let report = render::select(entries.iter(), Some("ABC"));
    let output = render::history(&report);
    assert_eq!(output.matches("Rule violation").count(), 198);
    assert!(output.find("Newest record").unwrap() < output.find("First in file").unwrap());
    assert!(!output.contains("Last tied record"));
    assert_eq!(output.contains("Showing 200 of 201 matching bans."), truncated);
}

#[cfg(feature = "cli_commands")]
#[test]
fn reports_show_future_bans_as_scheduled() {
    let record = ban();
    let now = record.time_of_ban - TimeDelta::seconds(1);
    let (_dir, manager) = state_with([record]);
    assert!(render::summary(&manager.report(None).unwrap(), now).contains("Scheduled"));
    assert!(render::details(&manager.report(Some("ABC")).unwrap(), now).contains("Scheduled"));
}

#[path = "writer_tests.rs"]
mod writer_tests;
