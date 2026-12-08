//! Route remote account moderation through the authorized native RPC.
use crate::unchained::{modules::administration::AccountBanCommand, tools::hook_globals::cli_args};
use unchained_sdk::Chivalry2::{Engine::FString, TBL::ATBLPlayerController};

const MAX_MODERATION_COMMAND_UNITS: usize = 8192;

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerAdminCmd_Implementation, || cli_args().is_server() && !cli_args().no_validate_players)]
unsafe fn server_admin_cmd(controller: *mut ATBLPlayerController, command: *const FString) {
    let Some(text) = (unsafe { command.as_ref() }) else {
        return;
    };
    let Ok(line) = text.copy_to_string() else {
        return;
    };
    let Some((name, args)) = AccountBanCommand::split_rpc(&line) else {
        unsafe { controller.ServerAdminCmd_Implementation(command) };
        return;
    };
    // The reflected RPC already validates; retain the same gate for direct native callers.
    if !unsafe { controller.ServerAdminCmd_Validate(command) } {
        return;
    }
    let result = if text.len() > MAX_MODERATION_COMMAND_UNITS {
        Err(format!(
            "moderation command exceeds {MAX_MODERATION_COMMAND_UNITS} UTF-16 storage units"
        ))
    } else {
        AccountBanCommand::parse_rpc_args(args, name)
            .and_then(|command| unsafe { command.execute(&(*controller).base, name) })
    };
    match result {
        Ok(()) => sinfo!("{name}: shared ban-list update queued"),
        Err(error) => swarn!("{name}: {error}"),
    }
}
