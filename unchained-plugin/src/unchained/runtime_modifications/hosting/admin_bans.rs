//! Route remote account moderation through the authorized native RPC.
use crate::unchained::{
    features::administration::{bans, Identity},
    modules::administration::{AccountBanCommand, PlayerKick},
    tools::{hook_globals::cli_args, peer_address},
};
use unchained_sdk::Chivalry2::{
    Engine::{AGameModeBase, APlayerController, FString, InvariantText, UNetConnection, UObjectType, UWorld},
    TBL::{ATBLGameState, ATBLPlayerController, ATBLPlayerState},
};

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
            .and_then(|command| unsafe { execute(&(*controller).base, command, name) })
    };
    match result {
        Ok(()) => sinfo!("{name}: shared ban-list update queued"),
        Err(error) => swarn!("{name}: {error}"),
    }
}

unsafe fn execute(moderator: &APlayerController, command: AccountBanCommand, name: &str) -> Result<(), String> {
    let (world, players) = if matches!(command, AccountBanCommand::UnbanById { .. }) {
        (None, None)
    } else {
        // Like ListPlayers, use the invoking controller's world.
        let world = unsafe { UWorld::from_ptr(moderator.base.GetWorld()) }.ok_or("Active world unavailable")?;
        (Some(world), Some(unsafe { connected_players(world) }?))
    };
    let moderator_state =
        unsafe { ATBLPlayerState::from_ptr(moderator.base.player_state) }.ok_or("Moderator identity unavailable")?;
    let moderator = unsafe { player_identity(moderator_state, moderator) };
    let kick = bans::with_manager(|manager| command.execute(manager, moderator, players.into_iter().flatten()))?;
    if let (Some(kick), Some(world)) = (kick, world) {
        if !unsafe { kick_player(world, &kick) } {
            let player_name = kick.player_name.as_deref().unwrap_or("<unknown>");
            let playfab_id = kick.playfab_id.as_deref().unwrap_or("<unknown>");
            swarn!("{name}: ban queued, but player {player_name:?} (PlayFab ID: {playfab_id}) could not be kicked");
        }
    }
    Ok(())
}

unsafe fn kick_player(world: &UWorld, kick: &PlayerKick) -> bool {
    // Disconnect the player without writing a native ban.
    unsafe { world.authority_game_mode.cast::<AGameModeBase>().as_ref() }
        .map(|mode| mode.game_session)
        .filter(|session| !session.is_null())
        .is_some_and(|session| unsafe {
            session.KickPlayer(kick.controller, InvariantText::new(&kick.reason).as_ptr())
        })
}

unsafe fn connected_players(
    world: &UWorld,
) -> Result<impl Iterator<Item = (Identity, *mut APlayerController)> + '_, String> {
    let state = unsafe { ATBLGameState::from_ptr(world.game_state) }.ok_or("Game state unavailable")?;
    Ok(state.player_array.as_slice().iter().filter_map(|&ptr| unsafe {
        let state = ATBLPlayerState::from_ptr(ptr)?;
        let owner = state.base.base.base.owner;
        let controller = APlayerController::from_ptr(owner)?;
        (controller.base.player_state == ptr.cast() && UNetConnection::from_ptr(controller.player).is_some())
            .then(|| (player_identity(state, controller), owner.cast()))
    }))
}

unsafe fn player_identity(state: &ATBLPlayerState, controller: &APlayerController) -> Identity {
    Identity {
        name: unsafe { state.base.get_player_name_bounded(513) },
        playfab_id: unsafe { state.playfab_oss_unique_id.to_native_string() },
        network_id: unsafe { state.base.unique_id.to_native_string() },
        ip_address: unsafe { peer_address::connection_ip(controller.player) },
    }
}
