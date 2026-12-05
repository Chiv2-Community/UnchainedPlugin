//! Route remote account moderation through the authorized native RPC.
use super::bans;
use crate::unchained::{
    features::ban_lists::model::{BanKey, Identity},
    modules::commands::bans::AccountBanCommand,
    tools::hook_globals::cli_args,
};
use clap::Parser;
use unchained_sdk::Chivalry2::{
    Engine::{AGameModeBase, APlayerController, FString, InvariantText, UNetConnection, UObject, UObjectType, UWorld},
    TBL::{ATBLGameState, ATBLPlayerController, ATBLPlayerState},
};

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerAdminCmd_Implementation, || cli_args().is_server() && !cli_args().no_validate_players)]
unsafe fn server_admin_cmd(controller: *mut ATBLPlayerController, command: *const FString) {
    let Some(line) = (unsafe { command.as_ref() }).and_then(|text| text.copy_to_string_bounded(8192).ok()) else {
        return;
    };
    let Some(name) = line.split_whitespace().next().and_then(AccountBanCommand::name) else {
        return unsafe { controller.ServerAdminCmd_Implementation(command) };
    };
    // The reflected RPC already validates; retain the same gate for direct native callers.
    if !unsafe { controller.ServerAdminCmd_Validate(command) } {
        return;
    }
    match unsafe { execute(controller, &line, name) } {
        Ok(()) => sinfo!("{name}: shared ban-list update queued"),
        Err(error) => swarn!("{name}: {error}"),
    }
}

unsafe fn execute(controller: *mut ATBLPlayerController, line: &str, name: &str) -> Result<(), String> {
    let args = shlex::split(line).ok_or("Invalid quoting")?;
    let parsed = AccountBanCommand::try_parse_from(
        ["admin", name]
            .into_iter()
            .chain(args.iter().skip(1).map(String::as_str)),
    )
    .map_err(|_| "Invalid moderation command arguments")?;
    let caller = unsafe { APlayerController::from_ptr(controller) }.ok_or("Moderator unavailable")?;
    let state =
        unsafe { ATBLPlayerState::from_ptr(caller.base.player_state) }.ok_or("Moderator identity unavailable")?;
    let actor = unsafe { identity(state, caller) };
    let world = unsafe { UObject::from_ptr(controller.cast()).and_then(|object| UWorld::from_ptr(object.GetWorld())) }
        .ok_or("Moderator world unavailable")?;
    let kick = bans::with_store(|store| {
        parsed.execute(store, actor, |target, by_name| unsafe {
            resolve(world, target, by_name)
        })
    })?;
    if let Some((player, reason)) = kick {
        // Native kick only: it disconnects the player without writing a native ban.
        let mode = unsafe { world.authority_game_mode.cast::<AGameModeBase>().as_ref() };
        let session = mode.map(|mode| mode.game_session).filter(|session| !session.is_null());
        if !session.is_some_and(|session| unsafe { session.KickPlayer(player, InvariantText::new(&reason).as_ptr()) }) {
            swarn!("{name}: ban queued, but the connected player could not be kicked");
        }
    }
    Ok(())
}

unsafe fn identity(state: &ATBLPlayerState, controller: &APlayerController) -> Identity {
    Identity {
        name: state.base.player_name_private.copy_to_string_bounded(513).ok(),
        playfab_id: unsafe { state.playfab_oss_unique_id.to_native_string() },
        network_id: unsafe { state.base.unique_id.to_native_string() },
        ip_address: unsafe { bans::connection_ip(controller.player) },
    }
}

unsafe fn resolve(
    world: &UWorld,
    target: &str,
    by_name: bool,
) -> Result<(Identity, Option<*mut APlayerController>), String> {
    let state = unsafe { ATBLGameState::from_ptr(world.game_state) }.ok_or("Game state unavailable")?;
    let mut matching = state.player_array.as_slice().iter().filter_map(|&ptr| unsafe {
        let state = ATBLPlayerState::from_ptr(ptr)?;
        let owner = state.base.base.base.owner.cast::<APlayerController>();
        let controller = APlayerController::from_ptr(owner)?;
        if controller.base.player_state != ptr.cast() || UNetConnection::from_ptr(controller.player).is_none() {
            return None;
        }
        let offender = identity(state, controller);
        let candidate = if by_name {
            offender.name.as_deref()
        } else {
            offender.playfab_id.as_deref()
        };
        candidate
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(target))
            .then_some((offender, Some(owner)))
    });
    if let Some(found) = matching.next() {
        if matching.next().is_some() {
            return Err("Multiple players matched; use a unique PlayFab ID".into());
        }
        return Ok(found);
    }
    if by_name {
        return Err("No connected player matched that name".into());
    }
    let BanKey::Playfab(id) = BanKey::playfab(target)? else {
        unreachable!()
    };
    Ok((
        Identity {
            playfab_id: Some(id),
            ..Identity::default()
        },
        None,
    ))
}
