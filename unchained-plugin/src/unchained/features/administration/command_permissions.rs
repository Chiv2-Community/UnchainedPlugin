//! Required roles for native and plugin commands, indexed independently on each execution side.
use crate::unchained::{
    commands::{CommandDeclaration, CommandSource, RpcRole},
    tools::{command_parser::valid_rpc_line, hook_globals::cli_args},
};
use std::{any::TypeId, collections::HashMap, sync::OnceLock};
use unchained_sdk::Chivalry2::{
    Engine::{FString, UObjectType},
    TBL::{ATBLPlayerController, TBLConsole::ConsoleCommandLists},
};

static COMMANDS: OnceLock<CommandPermissions> = OnceLock::new();

/// The game forwards the `admin` prefix; plugin console commands arrive without it.
pub(crate) fn admin_command(line: &str) -> Option<&str> {
    let (prefix, command) = line.trim_start().split_once(char::is_whitespace)?;
    prefix.eq_ignore_ascii_case("admin").then(|| command.trim_start())
}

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
    max_words: usize,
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
                permissions.get_required_permission(&name, side, role);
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
            .server_permission(admin_command(line).unwrap_or(line)).ok_or("Unknown server command")
    }

    pub(crate) fn native_lookup(&self, line: &str, on_server: bool) -> Option<RequiredPermission> {
        if let Some(command) = admin_command(line) {
            return self.server_permission(command);
        }
        let [client, server] = self.lookup(line);
        if on_server { server.or(client) } else { client.or(server) }
    }

    /// Override the native entry on the declaration's side, inheriting its role unless specified.
    fn add_command(&mut self, command: &'static CommandDeclaration) -> Result<(), String> {
        let side = if command.rpc.is_some() { Side::Server } else { Side::Client };
        let name = (command.name)();
        let entry = self.get_required_permission(&name, side, None);
        if entry.declaration.is_some() {
            return Err(format!("Duplicate {side:?} command: {name}"));
        }
        if let Some(RpcRole::Required(role)) = command.rpc {
            entry.role = Some(role);
        }
        entry.declaration = Some(command);
        Ok(())
    }

    /// Find the longest matching name (e.g. "stat FPS") independently on each side.
    fn lookup(&self, line: &str) -> PermissionsBySide {
        let mut key = String::new();
        let mut client = None;
        let mut server = None;
        for word in line.split_whitespace().take(self.max_words) {
            if !key.is_empty() {
                key.push(' ');
            }
            let start = key.len();
            key.push_str(word);
            key[start..].make_ascii_lowercase();
            if let Some([client_match, server_match]) = self.by_name.get(&key) {
                client = client_match.or(client);
                server = server_match.or(server);
            }
        }
        [client, server]
    }

    /// The first native list containing a name sets its default role on that side.
    fn get_required_permission(
        &mut self, name: &str, side: Side, role: Option<&'static str>,
    ) -> &mut RequiredPermission {
        let words: Vec<_> = name.split_whitespace().collect();
        self.max_words = self.max_words.max(words.len());
        let mut key = words.join(" ");
        key.make_ascii_lowercase();
        self.by_name.entry(key).or_default()[side as usize]
            .get_or_insert(RequiredPermission { side, role, declaration: None })
    }
}

impl RequiredPermission {
    // The native matcher can select a longer command than the plugin parser.
    // Never transfer its grant to the handler for a shorter prefix.
    fn check_handler(&self, expected: TypeId, source: CommandSource) -> Result<(), &'static str> {
        let declaration = self.declaration.ok_or("No plugin role declaration")?;
        if declaration.command_type != expected {
            return Err("Server role lookup selected a different command");
        }
        if !declaration.sources.contains(&source) {
            return Err("Command is unavailable from this source");
        }
        Ok(())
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
        self.check_handler(expected.command_type, source)?;
        unsafe { self.validate(controller, line) }?;
        Ok(expected.command_type)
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
    use crate::unchained::{commands::CommandArgs, modules::{cmd::CmdArgs, say::SayArgs}};
    use Side::{Client, Server};

    const SAY: RequiredPermission = RequiredPermission {
        side: Server,
        role: Some("admin"),
        declaration: Some(&SayArgs::DECLARATION),
    };

    #[test]
    fn host_uses_inherited_roles_instead_of_native_validation() {
        assert!(SAY.check_role(true, true, || panic!("local host")).is_ok());
        let custom = RequiredPermission { role: Some("referee"), ..SAY };
        assert!(custom.check_role(true, false, || true).is_err());
    }

    #[test]
    fn remote_player_needs_native_approval() {
        assert!(SAY.check_role(false, false, || false).is_err());
        assert!(SAY.check_role(false, false, || true).is_ok());
    }

    #[test]
    fn disabled_validation_rejects_remote_plugin_commands() {
        assert!(SAY.check_role(false, true, || panic!("validation disabled")).is_err());
    }

    #[test]
    fn grants_are_bound_to_the_registered_handler() {
        let source = CommandSource::ClientConsole;
        assert!(SAY.check_handler(TypeId::of::<SayArgs>(), source).is_ok());
        assert!(SAY.check_handler(TypeId::of::<CmdArgs>(), source).is_err());
    }

    #[test]
    fn cmd_is_not_available_from_chat() {
        let cmd = RequiredPermission { declaration: Some(&CmdArgs::DECLARATION), ..SAY };
        assert!(cmd.check_handler(TypeId::of::<CmdArgs>(), CommandSource::GameChat).is_err());
    }

    #[test]
    fn plugin_override_changes_only_the_server_role() {
        let mut index = CommandPermissions::default();
        index.get_required_permission("Say", Client, Some("limitedadmin"));
        index.get_required_permission("say", Server, Some("superadmin"));
        index.add_command(&SayArgs::DECLARATION).unwrap();
        assert_eq!(index.native_lookup("SAY hello", false).unwrap().role, Some("limitedadmin"));
        assert_eq!(index.server_permission("say hello").unwrap().role, Some("admin"));
    }

    #[test_case::test_case("stat memory", false, Some("limitedadmin"); "first native list wins")]
    #[test_case::test_case(" stat   FPS ", false, None; "longest client name is role free")]
    #[test_case::test_case("stat fps", true, Some("referee"); "server prefers its shorter name")]
    #[test_case::test_case("Admin stat fps", false, Some("referee"); "admin prefix forces server lookup")]
    fn native_role(line: &str, on_server: bool, expected: Option<&str>) {
        let mut index = CommandPermissions::default();
        index.get_required_permission("stat", Client, Some("limitedadmin"));
        index.get_required_permission("stat", Client, Some("admin"));
        index.get_required_permission("stat FPS", Client, None);
        index.get_required_permission("stat", Server, Some("referee"));
        assert_eq!(index.native_lookup(line, on_server).unwrap().role, expected);
    }

    #[test]
    fn admin_prefix_preserves_the_command_and_arguments() {
        assert_eq!(admin_command(" AdMiN  SaY \"Mixed  Case\""), Some("SaY \"Mixed  Case\""));
        assert_eq!(admin_command("adminchat hello"), None);
    }

    #[test]
    fn unmatched_commands_do_not_pick_up_a_grant() {
        let mut index = CommandPermissions::default();
        index.get_required_permission("stat", Client, Some("admin"));
        assert!(index.native_lookup("status", false).is_none());
        assert!(index.server_permission("stat fps").is_none());
    }
}
