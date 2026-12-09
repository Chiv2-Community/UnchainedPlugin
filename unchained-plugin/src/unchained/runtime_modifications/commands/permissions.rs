use crate::unchained::commands::{CommandDeclaration, RpcRole};
use std::{collections::HashMap, sync::OnceLock};
use unchained_sdk::Chivalry2::TBL::TBLConsole::ConsoleCommandLists;

static COMMANDS: OnceLock<CommandPermissions> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Client,
    Server,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct RequiredPermission {
    pub side: Side,
    pub role: Option<&'static str>,
    pub declaration: Option<&'static CommandDeclaration>,
}

#[derive(Default)]
struct CommandPermissions {
    by_name: HashMap<String, [Option<RequiredPermission>; 2]>,
    longest_name: usize,
}

/// Snapshot after engine startup on the game thread. Publish only a complete map.
pub(crate) unsafe fn initialize() -> Result<(), String> {
    if !unchained_macros_core::detour_is_attached("lookup_role") {
        return Err("Native command role lookup is not attached".into());
    }
    let lists = unsafe { &*ConsoleCommandLists.read() };
    let mut permissions = CommandPermissions::default();
    // Use native lookup order within each side. The shipping lookup returns
    // "dev" for the super-admin client list, "superadmin" for its server list.
    for (list, side, role) in [
        (&lists.client, Side::Client, None),
        (&lists.limited_admin_client, Side::Client, Some("limitedadmin")),
        (&lists.limited_admin_server, Side::Server, Some("limitedadmin")),
        (&lists.admin_client, Side::Client, Some("admin")),
        (&lists.admin_server, Side::Server, Some("admin")),
        (&lists.super_admin_client, Side::Client, Some("dev")),
        (&lists.super_admin_server, Side::Server, Some("superadmin")),
    ] {
        if list.len() > list.capacity() || list.len() > 16_384 || list.as_slice().len() != list.len() {
            return Err("Invalid native console command list".into());
        }
        for item in list.as_slice() {
            let name = item.copy_to_string().map_err(|e| format!("Invalid native command name: {e:?}"))?;
            permissions.add_native(&name, side, role);
        }
    }
    if permissions.by_name.is_empty() {
        return Err("Native console command lists are empty".into());
    }
    for command in inventory::iter::<CommandDeclaration> {
        permissions.register(command)?;
    }
    COMMANDS
        .set(permissions)
        .map_err(|_| "Command permissions already initialized".into())
}

pub(super) fn lookup(line: &str, side: Side) -> Option<RequiredPermission> {
    COMMANDS.get()?.lookup(line, side)
}

pub(super) fn native_lookup(line: &str, on_server: bool) -> Option<RequiredPermission> {
    let commands = COMMANDS.get()?;
    if let Some((prefix, command)) = line.trim_start().split_once(char::is_whitespace) {
        if prefix.eq_ignore_ascii_case("admin") && !command.trim().is_empty() {
            return commands.lookup(command, Side::Server);
        }
    }
    let (first, second) = if on_server {
        (Side::Server, Side::Client)
    } else {
        (Side::Client, Side::Server)
    };
    commands.lookup(line, first).or_else(|| commands.lookup(line, second))
}

impl CommandPermissions {
    fn slot(&mut self, name: &str, side: Side) -> &mut Option<RequiredPermission> {
        let words: Vec<_> = name.split_whitespace().collect();
        self.longest_name = self.longest_name.max(words.len());
        &mut self.by_name.entry(words.join(" ").to_ascii_lowercase()).or_default()[side as usize]
    }

    fn add_native(&mut self, name: &str, side: Side, role: Option<&'static str>) {
        self.slot(name, side).get_or_insert(RequiredPermission {
            side,
            role,
            declaration: None,
        });
    }

    fn register(&mut self, d: &'static CommandDeclaration) -> Result<(), String> {
        let side = if d.rpc.is_some() { Side::Server } else { Side::Client };
        let name = (d.name)();
        let entry = self.slot(&name, side);
        if entry.is_some_and(|p| p.declaration.is_some()) {
            return Err(format!("Duplicate {side:?} command: {name}"));
        }
        let role = match d.rpc {
            Some(RpcRole::Required(role)) => Some(role),
            _ => entry.and_then(|p| p.role),
        };
        *entry = Some(RequiredPermission {
            side,
            role,
            declaration: Some(d),
        });
        Ok(())
    }

    fn lookup(&self, line: &str, side: Side) -> Option<RequiredPermission> {
        // Names can include whitespace (e.g. "stat FPS"). Ignore arguments
        // after the longest possible name and prefer the most specific match.
        let mut key = String::new();
        let mut matched = None;
        for word in line.split_whitespace().take(self.longest_name) {
            if !key.is_empty() {
                key.push(' ');
            }
            key.push_str(&word.to_ascii_lowercase());
            if let Some(permission) = self.by_name.get(&key).and_then(|slots| slots[side as usize]) {
                matched = Some(permission);
            }
        }
        matched
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::commands::CommandSources;
    use std::any::TypeId;

    static OVERRIDE: CommandDeclaration = CommandDeclaration {
        name: || "JOIN".into(),
        args: TypeId::of::<()>,
        sources: CommandSources {
            console: true,
            server_console: true,
            chat: false,
            discord: false,
        },
        rpc: Some(RpcRole::Required("referee")),
    };

    #[test]
    fn server_override_preserves_the_independent_client_requirement() {
        let mut permissions = CommandPermissions::default();
        permissions.add_native("Join", Side::Client, Some("limitedadmin"));
        permissions.add_native("join", Side::Server, Some("admin"));
        assert_eq!(
            permissions.lookup("JOIN red", Side::Server).unwrap().role,
            Some("admin")
        );
        permissions.register(&OVERRIDE).unwrap();
        assert_eq!(
            permissions.lookup("join red", Side::Client).unwrap().role,
            Some("limitedadmin")
        );
        assert_eq!(
            permissions.lookup("join red", Side::Server).unwrap().role,
            Some("referee")
        );
    }

    #[test]
    fn native_precedence_and_multiword_entries_are_preserved() {
        let mut permissions = CommandPermissions::default();
        permissions.add_native("stat FPS", Side::Client, None);
        permissions.add_native("stat", Side::Client, Some("limitedadmin"));
        permissions.add_native("stat", Side::Client, Some("admin"));
        assert_eq!(permissions.lookup(" stat   fps ", Side::Client).unwrap().role, None);
        assert_eq!(
            permissions.lookup("stat memory", Side::Client).unwrap().role,
            Some("limitedadmin")
        );
        assert!(permissions.lookup("stat fps", Side::Server).is_none());
        assert!(permissions.lookup("status", Side::Client).is_none());
    }
}
