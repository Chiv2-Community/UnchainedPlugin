//! Native source: <https://github.com/Chiv2-Community/ArgonSDK/blob/main/Source/TBL/Public/EChatType.h>.

#![allow(non_snake_case)]
use unchained_sdk::Chivalry2::Engine::*;
use unchained_sdk::Chivalry2::TBL::EChatType::EChatType;
use tokio_util::sync::CancellationToken;
use crate::unchained::runtime_modifications::unchained_integration::game_thread::run_on_game_thread;
use unchained_sdk::Chivalry2::TBL::{ATBLGameState, ATBLPlayerController, ATBLPlayerState};

/// On the game thread, check that the owner still points back to this player.
pub(super) unsafe fn player_controller(player: &ATBLPlayerState) -> Option<*mut ATBLPlayerController> {
    let owner = player.base.base.base.owner.cast::<ATBLPlayerController>();
    let controller = ATBLPlayerController::from_ptr(owner)?;
    std::ptr::eq(controller.base.base.player_state, &player.base).then_some(owner)
}

/// Resolve the recipient on the game thread. Never broadcast if they left.
pub(crate) fn send_player_message(player_id: u64, message: String) {
    run_on_game_thread(move || unsafe {
        let Some(world) = crate::globals().world() else { return };
        let Some(state) = ATBLGameState::from_ptr((*world).game_state) else { return };
        for &ptr in state.player_array.as_slice() {
            let Some(player) = ATBLPlayerState::from_ptr(ptr) else { continue };
            if player.base.player_id as u64 != player_id { continue; }
            let Some(owner) = player_controller(player) else { return };
            let text = InvariantText::new(&message);
            owner.ClientReceiveLocalizedChat(text.as_ptr(), EChatType::ServerSay as u32);
            return;
        }
    });
}

/// The caller must have a live world on the game thread.
pub(super) unsafe fn broadcast_on_game_thread(world: *mut UWorld, message: &str, channel: EChatType) -> bool {
    use unchained_sdk::Chivalry2::TBL::UTBLSystemLibrary;
    let game_mode = UTBLSystemLibrary::GetTBLGameMode(world.as_uobject());
    if game_mode.is_null() { return false; }
    let text = InvariantText::new(message);
    game_mode.BroadcastLocalizedChat(text.as_ptr(), channel);
    true
}

pub(crate) type UWorldAccessor = fn() -> Option<*mut UWorld>;

pub fn send_ingame_message(message: String, chat_type: Option<EChatType>) {
    send_ingame_message_with_world(message, chat_type, || crate::globals().world(), None);
}

pub(crate) fn send_ingame_message_with_world(
    message: String,
    chat_type: Option<EChatType>,
    world_accessor: UWorldAccessor,
    cancellation: Option<CancellationToken>,
) {
    // Cancellation, world resolution and native work must share one game-thread job.
    run_on_game_thread(move || {
        if cancellation
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return;
        }
        let Some(world) = world_accessor().filter(|world| !world.is_null()) else {
            return;
        };
        unsafe { broadcast_on_game_thread(world, &message, chat_type.unwrap_or(EChatType::AllSay)); }
    });
}
