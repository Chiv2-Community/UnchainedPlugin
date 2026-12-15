//! Native command role lookup and server dispatch detours.
use crate::unchained::{
    events::models::CommandSource,
    features::{
        administration::command_permissions::{CommandPermissions, Side},
        console::dispatch_player,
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
        swarn!("Rejected unreadable RPC command");
        return;
    };
    let Some(permissions) = CommandPermissions::get() else {
        swarn!("Rejected RPC command: server role index unavailable");
        return;
    };
    if permissions.server_permission(&line).is_some_and(|p| p.declaration.is_some()) {
        unsafe { dispatch_player(controller, &line) };
        return;
    }
    match unsafe { permissions.authorize(controller, &line, &CommandSource::ClientConsole) } {
        Ok(_) => unsafe { controller.ServerAdminCmd_Implementation(command) },
        Err(reason) => swarn!("Rejected native RPC command: {reason}"),
    }
}
