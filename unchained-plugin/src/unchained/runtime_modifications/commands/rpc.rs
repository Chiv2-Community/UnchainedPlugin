//! Native command role lookup and server dispatch detours.
use crate::unchained::{
    events::models::CommandSource,
    features::{
        administration::command_permissions::{CommandPermissions, Side},
        console::publish,
    },
    tools::hook_globals::cli_args,
};
use unchained_sdk::Chivalry2::{Engine::FString, TBL::ATBLPlayerController};

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::LookupAdminCommandRole)]
unsafe fn lookup_role(command: *const FString, role: *mut FString, server: *mut bool) -> bool {
    if role.is_null() || server.is_null() {
        return false;
    }
    let Some(line) = (unsafe { command.as_ref() }).and_then(|s| s.copy_to_string().ok()) else {
        return false;
    };
    let Some(permission) = CommandPermissions::get().and_then(|p| p.native_lookup(&line, cli_args().is_server()))
    else {
        return unsafe { ATBLPlayerController::LookupAdminCommandRole(command, role, server) };
    };
    let Some(required) = permission.role else {
        return false;
    };
    unsafe {
        *role = FString::from(required);
        *server = permission.side == Side::Server;
    }
    true
}

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerAdminCmd_Implementation, || cli_args().is_server())]
unsafe fn dispatch(controller: *mut ATBLPlayerController, command: *const FString) {
    let Some(line) = (unsafe { command.as_ref() }).and_then(|s| s.copy_to_string().ok()) else {
        return;
    };
    let Some(permissions) = CommandPermissions::get() else {
        return;
    };
    unsafe {
        permissions.execute_if_authorized(controller, &line, CommandSource::ClientConsole, |permission| {
            if let Some(declaration) = permission.declaration {
                publish(controller, &line, declaration, CommandSource::ClientConsole);
                return;
            }
            if !cli_args().no_validate_players {
                if let Some((name, args)) =
                    crate::unchained::modules::administration::AccountBanCommand::split_rpc(&line)
                {
                    let result =
                        crate::unchained::modules::administration::AccountBanCommand::parse_rpc_args(args, name)
                            .and_then(|ban| ban.execute(&(*controller).base, name));
                    match result {
                        Ok(()) => sinfo!("{name}: shared ban-list update queued"),
                        Err(error) => swarn!("{name}: {error}"),
                    }
                    return;
                }
            }
            controller.ServerAdminCmd_Implementation(command);
        });
    }
}
