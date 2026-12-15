//! Required roles for native and plugin commands, indexed independently on each execution side.
use crate::unchained::commands::{CommandDeclaration, RpcRole};
use crate::unchained::{events::models::CommandSource, tools::hook_globals::cli_args};
use crate::unchained::tools::command_parser::valid_rpc_line;
use std::{collections::HashMap, sync::OnceLock};
use unchained_sdk::Chivalry2::TBL::TBLConsole::ConsoleCommandLists;
use unchained_sdk::Chivalry2::{Engine::FString, TBL::ATBLPlayerController};

static COMMANDS: OnceLock<CommandPermissions> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Client,
    Server,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RequiredPermission {
    pub side: Side,
    pub role: Option<&'static str>,
    pub declaration: Option<&'static CommandDeclaration>,
}

#[derive(Default)]
pub(crate) struct CommandPermissions {
    by_name: HashMap<String, [Option<RequiredPermission>; 2]>,
    longest_name: usize,
}

impl CommandPermissions {
    /// Snapshot the native lists and plugin declarations, then publish the complete registry.
    ///
    /// # Safety
    /// Call on the game thread after the engine has initialized its console lists.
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
                let name = item
                    .copy_to_string()
                    .map_err(|e| format!("Invalid native command name: {e:?}"))?;
                permissions.add_native(&name, side, role);
            }
        }
        if permissions.by_name.is_empty() {
            return Err("Native console command lists are empty".into());
        }
        for command in inventory::iter::<CommandDeclaration> {
            permissions.add_command(command)?;
        }
        COMMANDS
            .set(permissions)
            .map_err(|_| "Command permissions already initialized".into())
    }

    pub(crate) fn get() -> Option<&'static Self> {
        COMMANDS.get()
    }

    pub(crate) fn server_permission(&self, line: &str) -> Option<RequiredPermission> {
        self.required_permission(line, Side::Server)
    }

    /// Validate a command against the role that native lookup resolves for this line.
    /// # Safety
    /// Call on the game thread with the invoking player's live controller.
    pub(crate) unsafe fn authorize(
        &self,
        controller: *mut ATBLPlayerController,
        line: &str,
        source: &CommandSource,
    ) -> Result<RequiredPermission, &'static str> {
        if !valid_rpc_line(line) {
            return Err("Invalid RPC command line");
        }
        let permission = self.server_permission(line).ok_or("Unknown server command")?;
        if permission.role.is_none() {
            return Err("No server role configured for command");
        }
        if let Some(d) = permission.declaration {
            if cli_args().no_validate_players {
                return Err("Player validation is disabled");
            }
            if !d.sources.accepts(source) {
                return Err("Command is unavailable from this source");
            }
            if unsafe { ATBLPlayerController::command_player_state(controller) }.is_none() {
                return Err("Command has no valid player state");
            }
        }
        if !unsafe { controller.ServerAdminCmd_Validate(&FString::from(line)) } {
            return Err("Server denied command authorization");
        }
        Ok(permission)
    }

    pub(crate) fn native_lookup(&self, line: &str, on_server: bool) -> Option<RequiredPermission> {
        if let Some((prefix, command)) = line.trim_start().split_once(char::is_whitespace) {
            if prefix.eq_ignore_ascii_case("admin") && !command.trim().is_empty() {
                return self.required_permission(command, Side::Server);
            }
        }
        let (first, second) = if on_server {
            (Side::Server, Side::Client)
        } else {
            (Side::Client, Side::Server)
        };
        self.required_permission(line, first)
            .or_else(|| self.required_permission(line, second))
    }

    /// Override the native entry on the declaration's side, inheriting its role unless specified.
    pub(crate) fn add_command(&mut self, d: &'static CommandDeclaration) -> Result<(), String> {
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

    /// Return the requirement for this command line on exactly the requested side.
    pub(crate) fn required_permission(&self, line: &str, side: Side) -> Option<RequiredPermission> {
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
            permissions.required_permission("JOIN red", Side::Server).unwrap().role,
            Some("admin")
        );
        permissions.add_command(&OVERRIDE).unwrap();
        assert_eq!(
            permissions.required_permission("join red", Side::Client).unwrap().role,
            Some("limitedadmin")
        );
        assert_eq!(
            permissions.required_permission("join red", Side::Server).unwrap().role,
            Some("referee")
        );
    }

    #[test]
    fn native_precedence_and_multiword_entries_are_preserved() {
        let mut permissions = CommandPermissions::default();
        permissions.add_native("stat FPS", Side::Client, None);
        permissions.add_native("stat", Side::Client, Some("limitedadmin"));
        permissions.add_native("stat", Side::Client, Some("admin"));
        assert_eq!(
            permissions
                .required_permission(" stat   fps ", Side::Client)
                .unwrap()
                .role,
            None
        );
        assert_eq!(
            permissions
                .required_permission("stat memory", Side::Client)
                .unwrap()
                .role,
            Some("limitedadmin")
        );
        assert!(permissions.required_permission("stat fps", Side::Server).is_none());
        assert!(permissions.required_permission("status", Side::Client).is_none());
    }
}
