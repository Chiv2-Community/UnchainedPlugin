//! Host-owned access groups for verified remote players.
use crate::unchained::{
    features::ban_lists::files, modules::commands::roles::RoleCommand, tools::hook_globals::cli_args,
};
use clap::Parser;
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock},
};
use unchained_sdk::Chivalry2::{
    Engine::{FString, FWeakObjectPtr, GUObjectArray, TArray, UObject},
    TBL::{ATBLPlayerState, TBLOnlineAccount::FTBLOnlineAccount},
};

type Grants = BTreeMap<String, BTreeSet<String>>;
const MAX_BYTES: u64 = 1024 * 1024;
static GRANTS: RwLock<Option<Arc<Grants>>> = RwLock::new(None);
static WATCHER: Mutex<Option<notify::RecommendedWatcher>> = Mutex::new(None);
static PATH: OnceLock<PathBuf> = OnceLock::new();
static IO: Mutex<()> = Mutex::new(());

thread_local! {
    static PLAYERS: RefCell<Vec<(FWeakObjectPtr, String)>> = const { RefCell::new(Vec::new()) };
    static APPLIED: RefCell<Option<Arc<Grants>>> = const { RefCell::new(None) };
}

fn account(id: &str) -> Result<String, &'static str> {
    crate::unchained::features::auth::valid_account(id)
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

fn read(path: &Path) -> Result<Grants, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Grants::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("Permissions file exceeds size limit".into());
    }
    let input: Grants = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let mut normalized = Grants::new();
    for (id, roles) in input {
        let id = account(&id)?;
        let roles = roles.into_iter().map(|name| role(&name)).collect::<Result<_, _>>()?;
        if normalized.insert(id, roles).is_some() {
            return Err("Duplicate PlayFab ID".into());
        }
    }
    Ok(normalized)
}

fn publish(next: Grants) {
    if let Ok(mut current) = GRANTS.write() {
        if current.as_deref() != Some(&next) {
            *current = Some(Arc::new(next));
        }
    }
}

fn reload(path: &Path) {
    let Ok(_guard) = IO.lock() else { return };
    publish(read(path).unwrap_or_else(|error| {
        swarn!("Permissions reload failed; no remote roles granted: {error}");
        Grants::new()
    }));
}

pub(crate) fn start() -> Result<(), String> {
    let args = cli_args();
    let path = args
        .permissions_file
        .clone()
        .or_else(|| Some(files::hosting_directory()?.join("permissions.json")))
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

enum RoleActor {
    #[cfg(any(feature = "cli_commands", feature = "rcon_commands", test))]
    ServerConsole,
    VerifiedPlayer(String),
}

fn authorized(grants: &Grants, actor: &RoleActor, command: &RoleCommand) -> bool {
    match actor {
        #[cfg(any(feature = "cli_commands", feature = "rcon_commands", test))]
        RoleActor::ServerConsole => true,
        RoleActor::VerifiedPlayer(id) => grants.get(id).is_some_and(|roles| {
            let mut roles = roles.clone();
            expand_roles(&mut roles);
            roles.contains(command.required_role())
        }),
    }
}

fn update(path: &Path, actor: &RoleActor, command: RoleCommand) -> Result<(), String> {
    let _guard = IO.lock().map_err(|_| "Permissions update unavailable")?;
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
    let mut grants = read(path)?;
    if !authorized(&grants, actor, &command) {
        return Err(format!("This command requires the {} role", command.required_role()));
    }
    let (add, name, id) = command.into_parts();
    let role = role(&name)?;
    let id = account(&id)?;
    if add {
        grants.entry(id).or_default().insert(role);
    } else if let Some(roles) = grants.get_mut(&id) {
        roles.remove(&role);
        if roles.is_empty() {
            grants.remove(&id);
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&grants).map_err(|e| e.to_string())?;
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
    publish(grants);
    Ok(())
}

fn snapshot() -> Option<Arc<Grants>> {
    GRANTS.read().ok()?.clone()
}

unsafe fn tracked_account(player: *const ATBLPlayerState) -> Option<String> {
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow(|players| {
        players.iter().find_map(|(weak, id)| {
            (unsafe { weak.get_live_ptr(objects) }?.cast_const().cast() == player).then(|| id.clone())
        })
    })
}

pub(crate) unsafe fn remember(player: *mut ATBLPlayerState, account: String) {
    let Some(object) = (unsafe { UObject::from_ptr(player.cast()) }) else {
        return;
    };
    let account = account.to_ascii_uppercase();
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow_mut(|players| {
        players.retain(|(weak, _)| {
            unsafe { weak.get_live_ptr(objects) }.is_some_and(|p| p.cast::<ATBLPlayerState>() != player)
        });
        players.push((
            FWeakObjectPtr::new(&object.uobject_base_utility.uobject_base),
            account.clone(),
        ));
    });
    // Native Login can complete the account before it returns the verified PlayerState.
    unsafe { (*player).online_account.access_groups = native_groups(snapshot().as_deref(), Some(&account)) };
}

fn expand_roles(groups: &mut BTreeSet<String>) {
    if groups.contains("dev") {
        groups.insert("superadmin".into());
    }
    if groups.contains("superadmin") {
        groups.insert("admin".into());
    }
    if groups.contains("admin") {
        groups.insert("limitedadmin".into());
    }
}

fn native_groups(grants: Option<&Grants>, id: Option<&str>) -> TArray<FString> {
    let mut groups = id.and_then(|id| grants?.get(id)).cloned().unwrap_or_default();
    expand_roles(&mut groups);
    let mut native = TArray::new();
    for group in groups {
        native.push(FString::from(group.as_str()));
    }
    native
}

#[unchained_macros_core::bind_func_detour(FTBLOnlineAccount::OnLoaded, || cli_args().is_server())]
unsafe fn on_loaded(account: *mut FTBLOnlineAccount, _groups: *const TArray<FString>, owned_apps: *const TArray<i32>) {
    let player = unsafe { (*account).player_state }.cast::<ATBLPlayerState>();
    let verified = unsafe { tracked_account(player) };
    // Pass effective groups so native completion has no inherited groups to add.
    let groups = native_groups(snapshot().as_deref(), verified.as_deref());
    unsafe { account.OnLoaded(&groups, owned_apps) };
}

pub(crate) fn apply_reload() {
    let Some(next) = snapshot() else { return };
    if !APPLIED.with_borrow_mut(|last| {
        if last.as_ref().is_some_and(|value| Arc::ptr_eq(value, &next)) {
            return false;
        }
        *last = Some(Arc::clone(&next));
        true
    }) {
        return;
    }
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow_mut(|players| {
        players.retain(|(weak, id)| {
            let Some(player) = (unsafe { weak.get_live_ptr(objects) }) else {
                return false;
            };
            let player = player.cast::<ATBLPlayerState>();
            unsafe { (*player).online_account.access_groups = native_groups(Some(&next), Some(id)) };
            true
        })
    });
}

/// Consume role commands only from the server's native player-chat hook.
pub(crate) fn handle_chat(player: &ATBLPlayerState, message: &str) -> bool {
    let Some(line) = message.strip_prefix('!') else {
        return false;
    };
    if !is_role_command(line) {
        return false;
    }
    let Some(actor) = (unsafe { tracked_account(player) }) else {
        return true;
    };
    dispatch(line, RoleActor::VerifiedPlayer(actor));
    true
}

#[cfg(any(feature = "cli_commands", feature = "rcon_commands"))]
pub(crate) fn handle_server_console(line: &str) -> bool {
    if !is_role_command(line) {
        return false;
    }
    dispatch(line, RoleActor::ServerConsole);
    true
}

fn is_role_command(line: &str) -> bool {
    line.split_whitespace().next().is_some_and(RoleCommand::recognizes)
}

fn dispatch(line: &str, actor: RoleActor) {
    let parsed = shlex::split(line)
        .and_then(|args| RoleCommand::try_parse_from(std::iter::once("roles".to_owned()).chain(args)).ok());
    if let (Some(command), Some(path)) = (parsed, PATH.get()) {
        if !snapshot().is_some_and(|grants| authorized(&grants, &actor, &command)) {
            return;
        }
        // Bound the outstanding disk operations without stalling the game thread.
        static QUEUE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);
        if let Ok(permit) = QUEUE.try_acquire() {
            crate::unchained::features::tokio_runtime::TOKIO_RUNTIME.spawn_blocking(move || {
                let _permit = permit;
                if let Err(error) = update(path, &actor, command) {
                    swarn!("Role update failed: {error}");
                } else {
                    sinfo!("Permissions file updated");
                }
            });
        }
    }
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
    assert!(read(&path).unwrap()["A1"].contains("limitedadmin"));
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
    assert_eq!(add.required_role(), "superadmin");
    update(&path, &RoleActor::ServerConsole, add).unwrap();
    assert!(read(&path).unwrap()["ABC"].contains("superadmin"));
}

#[cfg(test)]
#[test_case::test_case("dev", &["admin", "dev", "limitedadmin", "superadmin"]; "dev inherits all")]
#[test_case::test_case("superadmin", &["admin", "limitedadmin", "superadmin"]; "superadmin inherits admin")]
#[test_case::test_case("admin", &["admin", "limitedadmin"]; "admin inherits limitedadmin")]
#[test_case::test_case("limitedadmin", &["limitedadmin"]; "limitedadmin inherits nothing")]
#[test_case::test_case("moderator", &["moderator"]; "custom roles inherit nothing")]
fn expands_host_roles(grant: &str, expected: &[&str]) {
    let mut groups = BTreeSet::from([grant.to_owned()]);
    expand_roles(&mut groups);
    assert_eq!(groups.iter().map(String::as_str).collect::<Vec<_>>(), expected);
    expand_roles(&mut groups);
    assert_eq!(groups.iter().map(String::as_str).collect::<Vec<_>>(), expected);
}
