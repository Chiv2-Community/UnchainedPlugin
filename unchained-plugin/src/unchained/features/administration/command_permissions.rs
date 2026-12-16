//! Required roles for native and plugin commands, indexed independently on each execution side.
use crate::unchained::commands::{CommandDeclaration, RpcRole};
use crate::unchained::{events::models::CommandSource, tools::hook_globals::cli_args};
use crate::unchained::tools::command_parser::valid_rpc_line;
use std::{any::TypeId, collections::HashMap, sync::OnceLock};
use unchained_sdk::Chivalry2::TBL::TBLConsole::ConsoleCommandLists;
use unchained_sdk::Chivalry2::{
    Engine::{FString, UObjectType},
    TBL::ATBLPlayerController,
};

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

type PermissionsBySide = [Option<RequiredPermission>; 2];

#[derive(Default)]
pub(crate) struct CommandPermissions {
    by_name: HashMap<String, PermissionsBySide>,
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
        self.lookup(line)[Side::Server as usize]
    }

    pub(crate) fn resolve_rpc(line: &str) -> Result<RequiredPermission, &'static str> {
        if !valid_rpc_line(line) {
            return Err("Invalid RPC command line");
        }
        Self::get().ok_or("Server role index unavailable")?
            .server_permission(line).ok_or("Unknown server command")
    }

    pub(crate) fn native_lookup(&self, line: &str, on_server: bool) -> Option<RequiredPermission> {
        if let Some((prefix, command)) = line.trim_start().split_once(char::is_whitespace) {
            if prefix.eq_ignore_ascii_case("admin") && !command.trim().is_empty() {
                return self.server_permission(command);
            }
        }
        let [client, server] = self.lookup(line);
        if on_server { server.or(client) } else { client.or(server) }
    }

    /// Override the native entry on the declaration's side, inheriting its role unless specified.
    fn add_command(&mut self, d: &'static CommandDeclaration) -> Result<(), String> {
        let side = if d.rpc.is_some() { Side::Server } else { Side::Client };
        let name = (d.name)();
        let entry = self.get_required_permission(&name, side);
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

    /// Find the longest matching name (e.g. "stat FPS") independently on each side.
    fn lookup(&self, line: &str) -> PermissionsBySide {
        let mut key = String::new();
        let mut matched = [None; 2];
        for word in line.split_whitespace().take(self.longest_name) {
            if !key.is_empty() {
                key.push(' ');
            }
            let start = key.len();
            key.push_str(word);
            key[start..].make_ascii_lowercase();
            if let Some(slots) = self.by_name.get(&key) {
                for permission in slots.iter().flatten() {
                    matched[permission.side as usize] = Some(*permission);
                }
            }
        }
        matched
    }

    fn get_required_permission(&mut self, name: &str, side: Side) -> &mut Option<RequiredPermission> {
        let words: Vec<_> = name.split_whitespace().collect();
        self.longest_name = self.longest_name.max(words.len());
        let mut key = words.join(" ");
        key.make_ascii_lowercase();
        &mut self.by_name.entry(key).or_default()[side as usize]
    }

    fn add_native(&mut self, name: &str, side: Side, role: Option<&'static str>) {
        self.get_required_permission(name, side).get_or_insert(RequiredPermission {
            side,
            role,
            declaration: None,
        });
    }
}

impl RequiredPermission {
    // The native matcher can select a longer command than the plugin parser.
    // Never transfer its grant to the handler for a shorter prefix.
    fn handler(&self, expected: TypeId, source: CommandSource) -> Result<TypeId, &'static str> {
        let declaration = self.declaration.ok_or("No plugin role declaration")?;
        if declaration.command_type != expected {
            return Err("Server role lookup selected a different command");
        }
        if !declaration.sources.contains(&source) {
            return Err("Command is unavailable from this source");
        }
        Ok(declaration.command_type)
    }

    /// # Safety
    /// Use the live invoking controller on the game thread and the line passed to `resolve_rpc`.
    pub(crate) unsafe fn authorize_plugin(
        self,
        controller: *mut ATBLPlayerController,
        line: &str,
        expected: &CommandDeclaration,
        source: CommandSource,
    ) -> Result<TypeId, &'static str> {
        let handler = self.handler(expected.command_type, source)?;
        unsafe { self.validate(controller, line) }?;
        Ok(handler)
    }

    /// Validate the original line on the game thread with the invoking controller.
    pub(crate) unsafe fn validate(
        self,
        controller: *mut ATBLPlayerController,
        line: &str,
    ) -> Result<(), &'static str> {
        let is_host = unsafe {
            ATBLPlayerController::from_ptr(controller).is_some_and(|player| super::is_local_host(player))
        };
        self.check_role(is_host, cli_args().no_validate_players, || unsafe {
            controller.ServerAdminCmd_Validate(&FString::from(line))
        })
    }

    fn check_role(
        self,
        is_host: bool,
        validation_disabled: bool,
        native_validate: impl FnOnce() -> bool,
    ) -> Result<(), &'static str> {
        let role = self.role.ok_or("No server role configured for command")?;
        if is_host {
            return super::roles::host_has_role(role).then_some(()).ok_or("Missing host role");
        }
        if self.declaration.is_some() && validation_disabled {
            return Err("Player validation is disabled");
        }
        native_validate().then_some(()).ok_or("Server denied command authorization")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static OVERRIDE: CommandDeclaration = CommandDeclaration {
        name: || "JOIN".into(),
        command_type: TypeId::of::<()>(),
        sources: &[CommandSource::ServerConsole, CommandSource::ClientConsole],
        rpc: Some(RpcRole::Required("referee")),
        discord_role: None,
    };

    #[test]
    fn host_inherits_dev_roles_without_granting_them_to_remote_players() {
        let mut permissions = CommandPermissions::default();
        permissions.add_command(&OVERRIDE).unwrap();
        let referee = permissions.server_permission("join").unwrap();
        let host = true;
        let remote = false;
        for role in ["dev", "superadmin", "admin", "limitedadmin"] {
            let permission = RequiredPermission { role: Some(role), ..referee };
            assert_eq!(permission.check_role(host, true, || panic!("local host")), Ok(()));
            assert!(permission.check_role(remote, false, || false).is_err());
            assert!(permission.check_role(remote, true, || panic!("validation disabled")).is_err());
            assert_eq!(permission.check_role(remote, false, || true), Ok(()));
        }
        assert!(referee.check_role(host, false, || true).is_err());
    }

    #[test]
    fn server_grant_requires_the_exact_handler_and_source() {
        let mut permissions = CommandPermissions::default();
        permissions.add_command(&OVERRIDE).unwrap();
        let permission = permissions.server_permission("join red").unwrap();
        let handler = OVERRIDE.command_type;
        assert!(permission.handler(TypeId::of::<u32>(), CommandSource::ClientConsole).is_err());
        assert!(permission.handler(handler, CommandSource::GameChat).is_err());
        assert_eq!(permission.handler(handler, CommandSource::ClientConsole), Ok(handler));
    }

    #[test]
    fn server_override_preserves_the_independent_client_requirement() {
        let mut permissions = CommandPermissions::default();
        permissions.add_native("Join", Side::Client, Some("limitedadmin"));
        permissions.add_native("join", Side::Server, Some("admin"));
        assert_eq!(
            permissions.server_permission("JOIN red").unwrap().role,
            Some("admin")
        );
        permissions.add_command(&OVERRIDE).unwrap();
        assert_eq!(
            permissions.native_lookup("join red", false).unwrap().role,
            Some("limitedadmin")
        );
        assert_eq!(
            permissions.server_permission("join red").unwrap().role,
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
                .native_lookup(" stat   fps ", false)
                .unwrap()
                .role,
            None
        );
        assert_eq!(
            permissions
                .native_lookup("stat memory", false)
                .unwrap()
                .role,
            Some("limitedadmin")
        );
        assert!(permissions.server_permission("stat fps").is_none());
        assert!(permissions.native_lookup("status", false).is_none());
    }

    #[test]
    fn preferred_side_wins_even_when_the_other_name_is_longer() {
        let mut permissions = CommandPermissions::default();
        permissions.add_native("stat FPS", Side::Client, None);
        permissions.add_native("stat", Side::Server, Some("referee"));
        assert_eq!(permissions.native_lookup("STAT fps", false).unwrap().side, Side::Client);
        assert_eq!(permissions.native_lookup("STAT fps", true).unwrap().role, Some("referee"));
        assert_eq!(permissions.native_lookup("Admin  stat FPS", false).unwrap().role, Some("referee"));
    }
}
