//! Host-owned access groups for the local host and verified remote players.
use super::roles::{self, Inheritance};
use crate::unchained::{
    events::models::RolePrincipal,
    tools::{
        hook_globals::cli_args,
        json_file::{Decoded, JsonFile, JsonFileOptions},
        playfab_id,
    },
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, LazyLock},
    time::Duration,
};

static SHARED: RwLock<Option<JsonFile<Permissions>>> = RwLock::new(None);
static LOCAL: LazyLock<RwLock<Arc<Permissions>>> = LazyLock::new(|| RwLock::new(Arc::default()));

#[derive(Debug, Eq, PartialEq, Serialize)]
pub(crate) struct Permissions {
    user_roles: Grants,
    role_inheritence: Inheritance,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            user_roles: Grants::new(),
            role_inheritence: roles::defaults(),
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
        roles::expand(&self.role_inheritence, self.user_roles.get(id).cloned().unwrap_or_default())
    }

    pub(crate) fn host_roles(&self) -> BTreeSet<String> {
        roles::host_roles(&self.role_inheritence)
    }

    pub(crate) fn roles_for(&self, principal: &RolePrincipal) -> BTreeSet<String> {
        match principal {
            RolePrincipal::LocalHost => self.host_roles(),
            RolePrincipal::Account(id) => self.effective_roles(id),
        }
    }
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
    let mut options = JsonFileOptions::new(decode);
    if let Some(limit) = args.permissions_max_bytes {
        options.max_bytes = limit.get();
    }
    if args.is_server() {
        options.check_interval = Duration::from_secs(args.permissions_check_interval_secs.get().into());
        let file = JsonFile::open_with_options(path, options)?;
        *SHARED.write() = Some(file);
    } else {
        // Standalone games only use the inheritance graph. Never migrate or watch the host file.
        let mut permissions = options.read(path)?;
        permissions.user_roles.clear();
        *LOCAL.write() = Arc::new(permissions);
    }
    Ok(())
}

pub(crate) fn shutdown() {
    let file = SHARED.write().take();
    drop(file);
}

pub(crate) fn edit(change: impl FnOnce(&mut Permissions) -> Result<(), String>) -> Result<(), String> {
    SHARED.read().as_ref().ok_or("Permissions file unavailable")?.edit(change)
}

pub(crate) fn snapshot() -> Arc<Permissions> {
    // A failed reload must revoke remote grants until a valid document is restored.
    SHARED
        .read()
        .as_ref()
        .and_then(|file| file.snapshot().ok())
        .unwrap_or_else(|| LOCAL.read().clone())
}

type Grants = BTreeMap<String, BTreeSet<String>>;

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

fn account(id: &str) -> Result<String, &'static str> {
    playfab_id::valid_account_id_string(id)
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

fn decode(bytes: &[u8]) -> Result<Decoded<Permissions>, String> {
    let (input, inheritance) = match serde_json::from_slice(bytes).map_err(|e| e.to_string())? {
        StoredPermissions::Current(file) => (file.user_roles, file.role_inheritence),
        StoredPermissions::Legacy(roles) => (roles, None),
    };
    let mut user_roles = Grants::new();
    for (id, roles) in input {
        let id = account(&id)?;
        let roles = roles.into_iter().map(|name| role(&name)).collect::<Result<_, _>>()?;
        if user_roles.insert(id, roles).is_some() {
            return Err("Duplicate PlayFab ID".into());
        }
    }
    let needs_migration = inheritance.is_none();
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
        None => roles::defaults(),
    };
    Ok(Decoded {
        value: Permissions { user_roles, role_inheritence },
        needs_migration,
    })
}

#[cfg(test)]
mod tests;
