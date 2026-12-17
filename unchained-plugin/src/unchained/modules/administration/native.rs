use super::{AccountBanCommand, Identity, PlayerKick};
use crate::unchained::{features::administration::bans, tools::peer_address};
use unchained_sdk::Chivalry2::{
    Engine::{AGameModeBase, APlayerController, InvariantText, UNetConnection, UObjectType, UWorld},
    TBL::{ATBLGameState, ATBLPlayerState},
};

impl AccountBanCommand {
    /// Execute an authorized account moderation RPC on the game thread.
    ///
    /// # Safety
    /// `controller` must be the live invoking player controller.
    pub(crate) unsafe fn execute(self, controller: &APlayerController, name: &str) -> Result<(), String> {
        let moderator_state = unsafe { ATBLPlayerState::from_ptr(controller.base.player_state) }
            .ok_or("Moderator identity unavailable")?;
        let moderator = unsafe { player_identity(moderator_state, controller) };
        if matches!(self, Self::UnbanById { .. }) {
            return bans::with_manager(|manager| self.queue_change(manager, moderator, []).map(drop));
        }

        let world = unsafe { UWorld::from_ptr(controller.base.GetWorld()) }.ok_or("Active world unavailable")?;
        let players = unsafe { connected_players(world) }?;
        let kick = bans::with_manager(|manager| self.queue_change(manager, moderator, players))?;
        if let Some(kick) = kick {
            if !unsafe { kick_player(world, &kick) } {
                let player_name = kick.player_name.as_deref().unwrap_or("<unknown>");
                let playfab_id = kick.playfab_id.as_deref().unwrap_or("<unknown>");
                swarn!("{name}: ban queued, but player {player_name:?} (PlayFab ID: {playfab_id}) could not be kicked");
            }
        }
        Ok(())
    }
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
