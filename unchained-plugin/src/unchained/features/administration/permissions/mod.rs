//! Host-owned access groups for verified remote players.
use crate::unchained::tools::hook_globals::cli_args;
use notify::{EventKind, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock},
};

type Grants = BTreeMap<String, BTreeSet<String>>;

type Inheritance = BTreeMap<String, BTreeSet<String>>;

#[derive(Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Permissions {
    user_roles: Grants,
    role_inheritence: Inheritance,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            user_roles: Grants::new(),
            role_inheritence: BTreeMap::from([
                ("superadmin".into(), BTreeSet::from(["admin".into()])),
                ("admin".into(), BTreeSet::from(["limitedadmin".into()])),
                ("dev".into(), BTreeSet::from(["superadmin".into()])),
            ]),
        }
    }
}

impl Permissions {
    pub(crate) fn set_role(&mut self, id: &str, name: &str, add: bool) -> Result<(), String> {
        let id = account(id)?;
        let role = role(name)?;
        if add {
            self.user_roles.entry(id).or_default().insert(role);
        } else if let Some(roles) = self.user_roles.get_mut(&id) {
            roles.remove(&role);
            if roles.is_empty() {
                self.user_roles.remove(&id);
            }
        }
        Ok(())
    }

    pub(crate) fn effective_roles(&self, id: &str) -> BTreeSet<String> {
        let mut roles = self.user_roles.get(id).cloned().unwrap_or_default();
        let mut pending: Vec<_> = roles.iter().cloned().collect();
        while let Some(name) = pending.pop() {
            if let Some(inherited) = self.role_inheritence.get(&name) {
                for name in inherited {
                    if roles.insert(name.clone()) {
                        pending.push(name.clone());
                    }
                }
            }
        }
        roles
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PermissionsFile {
    #[serde(default)]
    user_roles: Grants,
    role_inheritence: Option<Inheritance>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredPermissions {
    Current(PermissionsFile),
    Legacy(Grants),
}

const MAX_BYTES: u64 = 1024 * 1024;
static GRANTS: RwLock<Option<Arc<Permissions>>> = RwLock::new(None);
static WATCHER: Mutex<Option<notify::RecommendedWatcher>> = Mutex::new(None);
static PATH: OnceLock<PathBuf> = OnceLock::new();
static IO: Mutex<()> = Mutex::new(());

fn account(id: &str) -> Result<String, &'static str> {
    crate::unchained::tools::playfab_id::valid_account_id_string(id)
        .then(|| id.to_ascii_uppercase())
        .ok_or("Invalid PlayFab ID")
}

fn role(name: &str) -> Result<String, &'static str> {
    (!name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'))
    .then(|| name.to_ascii_lowercase())
    .ok_or("Invalid role name")
}

fn read(path: &Path) -> Result<(Permissions, bool), String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((Permissions::default(), true)),
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Permissions file exceeds size limit".into());
    }
    let (input, inheritance) = match serde_json::from_slice(&bytes).map_err(|e| e.to_string())? {
        StoredPermissions::Current(file) => (file.user_roles, file.role_inheritence),
        StoredPermissions::Legacy(roles) => (roles, None),
    };
    let mut normalized = Grants::new();
    for (id, roles) in input {
        let id = account(&id)?;
        let roles = roles.into_iter().map(|name| role(&name)).collect::<Result<_, _>>()?;
        if normalized.insert(id, roles).is_some() {
            return Err("Duplicate PlayFab ID".into());
        }
    }
    let needs_write = inheritance.is_none();
    let role_inheritence = match inheritance {
        Some(input) => {
            let mut normalized = Inheritance::new();
            for (name, inherited) in input {
                let inherited = inherited.iter().map(|name| role(name)).collect::<Result<_, _>>()?;
                if normalized.insert(role(&name)?, inherited).is_some() {
                    return Err("Duplicate inheritance role".into());
                }
            }
            normalized
        }
        None => Permissions::default().role_inheritence,
    };
    Ok((
        Permissions {
            user_roles: normalized,
            role_inheritence,
        },
        needs_write,
    ))
}

fn publish(next: Permissions) {
    if let Ok(mut current) = GRANTS.write() {
        if current.as_deref() != Some(&next) {
            *current = Some(Arc::new(next));
        }
    }
}

fn reload(path: &Path) {
    let Ok(_guard) = IO.lock() else { return };
    publish(load(path).unwrap_or_else(|error| {
        swarn!("Permissions reload failed; no remote roles granted: {error}");
        Permissions::default()
    }));
}

fn load(path: &Path) -> Result<Permissions, String> {
    let (permissions, needs_write) = read(path)?;
    if !needs_write {
        return Ok(permissions);
    }
    let _lock = lock_file(path)?;
    // Another writer may have migrated or edited the file before we got the lock.
    let (permissions, needs_write) = read(path)?;
    if needs_write {
        write(path, &permissions)?;
    }
    Ok(permissions)
}

pub(crate) fn start() -> Result<(), String> {
    let args = cli_args();
    let path = args
        .permissions_file
        .clone()
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|base| {
            PathBuf::from(base).join("Chivalry 2").join("unchained").join("hosting").join("permissions.json")
        }))
        .ok_or("Cannot determine permissions path")?;
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let parent = path.parent().ok_or("Permissions file has no parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut watcher = notify::recommended_watcher({
        let path = path.clone();
        move |event: notify::Result<notify::Event>| match event {
            Ok(event)
                if !matches!(event.kind, EventKind::Access(_))
                    && event
                        .paths
                        .iter()
                        .any(|changed| changed.as_os_str().eq_ignore_ascii_case(path.as_os_str())) =>
            {
                reload(&path)
            }
            Err(error) => {
                swarn!("Permissions watcher error: {error}");
                reload(&path);
            }
            _ => {}
        }
    })
    .map_err(|e| e.to_string())?;
    watcher
        .watch(parent, RecursiveMode::NonRecursive)
        .map_err(|e| e.to_string())?;
    reload(&path);
    PATH.set(path).map_err(|_| "Permissions already configured")?;
    *WATCHER.lock().map_err(|_| "Permissions watcher unavailable")? = Some(watcher);
    Ok(())
}

pub(crate) fn shutdown() {
    if let Ok(mut watcher) = WATCHER.lock() {
        drop(watcher.take());
    }
}

fn lock_file(path: &Path) -> Result<File, String> {
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|e| e.to_string())?;
    lock.try_lock().map_err(|_| "Permissions file is busy; retry")?;
    Ok(lock)
}

pub(crate) fn edit(change: impl FnOnce(&mut Permissions) -> Result<(), String>) -> Result<(), String> {
    edit_at(PATH.get().ok_or("Permissions file unavailable")?, change)
}

fn edit_at(path: &Path, change: impl FnOnce(&mut Permissions) -> Result<(), String>) -> Result<(), String> {
    let _guard = IO.lock().map_err(|_| "Permissions update unavailable")?;
    let _lock = lock_file(path)?;
    let (mut grants, _) = read(path)?;
    change(&mut grants)?;
    write(path, &grants)?;
    publish(grants);
    Ok(())
}

fn write(path: &Path, grants: &Permissions) -> Result<(), String> {
    let mut bytes = serde_json::to_vec_pretty(grants).map_err(|e| e.to_string())?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Permissions file exceeds size limit".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing permissions directory")?)
        .map_err(|e| e.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn snapshot() -> Option<Arc<Permissions>> {
    GRANTS.read().ok()?.clone()
}

#[cfg(test)]
use crate::unchained::modules::{administration::RoleCommand, administration_roles::RoleActor};
#[cfg(test)]
use clap::Parser;

#[cfg(test)]
fn update(path: &Path, actor: &RoleActor, command: RoleCommand) -> Result<(), String> {
    edit_at(path, |grants| command.apply(grants, actor))
}
#[cfg(test)]
#[test]
fn updates_authorize_against_the_locked_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    fs::write(&path, r#"{"abc":["superadmin"],"def":["admin"],"fed":["dev"]}"#).unwrap();
    let player = |id: &str| RoleActor::VerifiedPlayer(id.to_owned());
    let add = || RoleCommand::try_parse_from(["roles", "add-role", "limitedadmin", "A1"]).unwrap();
    assert!(update(&path, &player("DEF"), add()).is_err());
    let lock = File::create(dir.path().join("permissions.json.lock")).unwrap();
    lock.lock().unwrap();
    assert!(update(&path, &player("ABC"), add()).is_err());
    drop(lock);
    update(&path, &player("FED"), add()).unwrap();
    assert!(read(&path).unwrap().0.user_roles["A1"].contains("limitedadmin"));
    let remove = RoleCommand::try_parse_from(["roles", "remove-role", "superadmin", "ABC"]).unwrap();
    update(&path, &player("ABC"), remove).unwrap();
    assert!(update(&path, &player("ABC"), add()).is_err());
}

#[cfg(test)]
#[test]
fn server_console_can_seed_roles_without_an_existing_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    let add = RoleCommand::try_parse_from(["roles", "add-role", "superadmin", "ABC"]).unwrap();
    assert_eq!(add.required_role(), Some("superadmin"));
    update(&path, &RoleActor::ServerConsole, add).unwrap();
    assert!(read(&path).unwrap().0.user_roles["ABC"].contains("superadmin"));
}

#[cfg(test)]
#[test_case::test_case("dev", &["admin", "dev", "limitedadmin", "superadmin"]; "dev inherits all")]
#[test_case::test_case("superadmin", &["admin", "limitedadmin", "superadmin"]; "superadmin inherits admin")]
#[test_case::test_case("admin", &["admin", "limitedadmin"]; "admin inherits limitedadmin")]
#[test_case::test_case("limitedadmin", &["limitedadmin"]; "limitedadmin inherits nothing")]
#[test_case::test_case("moderator", &["moderator"]; "custom roles inherit nothing")]
fn expands_host_roles(grant: &str, expected: &[&str]) {
    let mut permissions = Permissions::default();
    permissions
        .user_roles
        .insert("ABC".into(), BTreeSet::from([grant.into()]));
    let groups = permissions.effective_roles("ABC");
    assert_eq!(groups.iter().map(String::as_str).collect::<Vec<_>>(), expected);
}

#[cfg(test)]
#[test]
fn missing_inheritance_is_written_and_legacy_assignments_migrate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    for input in [r#"{"abc":["dev"]}"#, r#"{"user_roles":{"abc":["dev"]}}"#] {
        fs::write(&path, input).unwrap();
        let loaded = load(&path).unwrap();
        let (stored, needs_write) = read(&path).unwrap();
        assert!(!needs_write);
        assert_eq!(loaded, stored);
        assert_eq!(stored.role_inheritence, Permissions::default().role_inheritence);
        assert_eq!(stored.user_roles["ABC"], BTreeSet::from(["dev".into()]));
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(json["role_inheritence"]["dev"], serde_json::json!(["superadmin"]));
    }
}

#[cfg(test)]
#[test]
fn custom_inheritance_follows_chains_and_stops_at_cycles() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    fs::write(
        &path,
        r#"{
        "user_roles":{"ABC":["OWNER"]},
        "role_inheritence":{"Owner":["senior","audit"],"senior":["owner"],"audit":["superadmin"]}
    }"#,
    )
    .unwrap();
    let (permissions, needs_write) = read(&path).unwrap();
    assert!(!needs_write);
    assert_eq!(
        permissions.effective_roles("ABC"),
        BTreeSet::from(["owner".into(), "senior".into(), "audit".into(), "superadmin".into(),])
    );
    let command = RoleCommand::try_parse_from(["roles", "add-role", "test", "ABC"]).unwrap();
    assert!(command.authorized(&permissions, &RoleActor::VerifiedPlayer("ABC".into())));
}

#[cfg(test)]
#[test]
fn rejects_scalar_inheritance_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    fs::write(
        &path,
        r#"{"user_roles":{"ABC":["dev"]},"role_inheritence":{"dev":"superadmin"}}"#,
    )
    .unwrap();
    assert!(read(&path).is_err());
}

#[cfg(test)]
#[test]
fn role_updates_preserve_an_explicitly_empty_inheritance_map() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("permissions.json");
    fs::write(&path, r#"{"user_roles":{},"role_inheritence":{}}"#).unwrap();
    let add = RoleCommand::try_parse_from(["roles", "add-role", "dev", "ABC"]).unwrap();
    update(&path, &RoleActor::ServerConsole, add).unwrap();
    let (stored, needs_write) = read(&path).unwrap();
    assert!(!needs_write);
    assert!(stored.role_inheritence.is_empty());
    assert_eq!(stored.effective_roles("ABC"), BTreeSet::from(["dev".into()]));
}
