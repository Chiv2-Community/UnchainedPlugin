use super::*;
use crate::unchained::modules::administration_roles::apply_edit;
use std::{fs, path::Path};

fn open(path: &Path) -> JsonFile<Permissions> {
    JsonFile::open_with_options(path, JsonFileOptions::new(decode)).unwrap()
}

#[test]
fn role_edits_recheck_authority_against_the_locked_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    fs::write(&path, r#"{"abc":["superadmin"],"def":["admin"],"fed":["dev"]}"#).unwrap();
    let first = open(&path);
    let second = open(&path);
    let grant = |id: &str| {
        let actor = RolePrincipal::Account(id.into());
        first.edit(|grants| apply_edit(grants, Some(&actor), "A1", "limitedadmin", true))
    };
    assert!(grant("DEF").is_err());
    grant("FED").unwrap();
    second.edit(|grants| grants.set_role("ABC", "superadmin", false)).unwrap();
    assert!(grant("ABC").is_err());
    assert!(second.snapshot().unwrap().user_roles["A1"].contains("limitedadmin"));
}

#[test]
fn two_hosts_share_grants_and_revocations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    let first = open(&path);
    let second = open(&path);
    first.edit(|grants| apply_edit(grants, None, "ABC", "superadmin", true)).unwrap();
    wait_for(&second, |grants| grants.effective_roles("ABC").contains("admin"));
    second.edit(|grants| apply_edit(grants, None, "ABC", "superadmin", false)).unwrap();
    wait_for(&first, |grants| grants.effective_roles("ABC").is_empty());
}

fn wait_for(file: &JsonFile<Permissions>, check: impl Fn(&Permissions) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !check(&file.snapshot().unwrap()) {
        assert!(std::time::Instant::now() < deadline, "role change was not observed");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test_case::test_case("dev", &["admin", "dev", "limitedadmin", "superadmin"]; "dev inherits all")]
#[test_case::test_case("superadmin", &["admin", "limitedadmin", "superadmin"]; "superadmin inherits admin")]
#[test_case::test_case("admin", &["admin", "limitedadmin"]; "admin inherits limitedadmin")]
#[test_case::test_case("limitedadmin", &["limitedadmin"]; "limitedadmin inherits nothing")]
#[test_case::test_case("moderator", &["moderator"]; "custom roles inherit nothing")]
fn expands_host_roles(grant: &str, expected: &[&str]) {
    let mut permissions = Permissions::default();
    permissions.set_role("ABC", grant, true).unwrap();
    let groups = permissions.effective_roles("ABC");
    assert_eq!(groups.iter().map(String::as_str).collect::<Vec<_>>(), expected);
}

#[test_case::test_case(r#"{"abc":["dev"]}"#; "legacy assignments")]
#[test_case::test_case(r#"{"user_roles":{"abc":["dev"]}}"#; "missing inheritance")]
fn migration_writes_default_inheritance(input: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    fs::write(&path, input).unwrap();
    let loaded = open(&path).snapshot().unwrap();
    let stored = decode(&fs::read(&path).unwrap()).unwrap();
    assert!(!stored.needs_migration);
    assert_eq!(*loaded, stored.value);
    assert_eq!(loaded.role_inheritence, roles::defaults());
    assert_eq!(loaded.user_roles["ABC"], BTreeSet::from(["dev".into()]));
}

#[test]
fn custom_inheritance_follows_chains_and_stops_at_cycles() {
    let permissions = decode(br#"{
        "user_roles":{"ABC":["OWNER"]},
        "role_inheritence":{"Owner":["senior","audit"],"senior":["owner"],"audit":["superadmin"]}
    }"#).unwrap().value;
    assert_eq!(
        permissions.effective_roles("ABC"),
        BTreeSet::from(["owner".into(), "senior".into(), "audit".into(), "superadmin".into()])
    );
}

#[test]
fn rejects_scalar_inheritance_values() {
    assert!(decode(br#"{"user_roles":{"ABC":["dev"]},"role_inheritence":{"dev":"superadmin"}}"#).is_err());
}

#[test]
fn role_updates_preserve_an_explicitly_empty_inheritance_map() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    fs::write(&path, r#"{"user_roles":{},"role_inheritence":{}}"#).unwrap();
    open(&path).edit(|grants| apply_edit(grants, None, "ABC", "dev", true)).unwrap();
    let stored = decode(&fs::read(&path).unwrap()).unwrap();
    assert!(!stored.needs_migration);
    let stored = stored.value;
    assert!(stored.role_inheritence.is_empty());
    assert_eq!(stored.effective_roles("ABC"), BTreeSet::from(["dev".into()]));
    assert_eq!(stored.host_roles(), stored.effective_roles("ABC"));
}

#[test]
fn host_and_verified_dev_follow_the_same_file_including_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    let file = open(&path);
    let edit = |grants: &mut Permissions| apply_edit(grants, Some(&RolePrincipal::LocalHost), "123", "referee", true);
    file.edit(edit).unwrap();
    fs::write(&path, r#"{"user_roles":{"ABC":["dev"]},"role_inheritence":{"DEV":["Owner"],"owner":["dev","Audit"]}}"#).unwrap();
    assert!(file.edit(edit).is_err());
    let grants = JsonFileOptions::new(decode).read(&path).unwrap();
    assert_eq!(grants.host_roles(), grants.effective_roles("ABC"));
    assert_eq!(grants.host_roles(), BTreeSet::from(["dev".into(), "owner".into(), "audit".into()]));
}
