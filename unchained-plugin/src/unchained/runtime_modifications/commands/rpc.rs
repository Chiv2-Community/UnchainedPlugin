//! Native command role lookup and server dispatch detours.
use crate::unchained::{
    features::{
        administration::command_permissions::{admin_command, CommandPermissions, RequiredPermission, Side},
        console::dispatch_player,
    },
    modules::administration::AccountBanCommand,
    tools::hook_globals::cli_args,
};
use unchained_sdk::Chivalry2::{Engine::FString, TBL::ATBLPlayerController};

unsafe fn command_line(command: *const FString) -> Option<String> {
    unsafe { command.as_ref() }?.copy_to_string().ok()
}

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::LookupAdminCommandRole)]
unsafe fn lookup_role(command: *const FString, role: *mut FString, server: *mut bool) -> bool {
    if role.is_null() || server.is_null() {
        return false;
    }
    let Some(line) = (unsafe { command_line(command) }) else {
        return false;
    };
    match CommandPermissions::get().and_then(|index| index.native_lookup(&line, cli_args().is_server())) {
        Some(RequiredPermission { role: Some(required), side, .. }) => unsafe {
            *role = FString::from(required);
            *server = side == Side::Server;
            true
        },
        Some(_) => false, // A known role-free command must not fall through to native lookup.
        None => unsafe { ATBLPlayerController::LookupAdminCommandRole(command, role, server) },
    }
}

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerAdminCmd_Implementation, || cli_args().is_server())]
unsafe fn dispatch(controller: *mut ATBLPlayerController, command: *const FString) {
    let Some(line) = (unsafe { command_line(command) }) else {
        swarn!("Rejected unreadable RPC command");
        return;
    };
    match CommandPermissions::resolve_rpc(&line) {
        Err(reason) => swarn!("Rejected RPC command: {reason}"),
        Ok(permission) if permission.declaration.is_some() => unsafe {
            dispatch_player(controller, &line, permission)
        },
        Ok(permission) => match unsafe { permission.validate(controller, &line) } {
            Ok(()) => {
                if !cli_args().no_validate_players {
                    let body = admin_command(&line).unwrap_or(&line);
                    if let Some((name, args)) = AccountBanCommand::split_rpc(body) {
                        let result = AccountBanCommand::parse_rpc_args(args, name)
                            .and_then(|ban| unsafe { ban.execute(&(*controller).base, name) });
                        match result {
                            Ok(()) => sinfo!("{name}: shared ban-list update queued"),
                            Err(error) => swarn!("{name}: {error}"),
                        }
                        return;
                    }
                }
                unsafe { controller.ServerAdminCmd_Implementation(command) }
            }
            Err(reason) => swarn!("Rejected native RPC command: {reason}"),
        },
    }
}
