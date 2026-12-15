//! Native source: <https://github.com/Chiv2-Community/ArgonSDK/blob/main/Source/TBL/Public/EChatType.h>.

#![allow(non_snake_case)]
use unchained_sdk::Chivalry2::Engine::*;
use unchained_sdk::Chivalry2::TBL::EChatType::EChatType;
use tokio_util::sync::CancellationToken;
use crate::unchained::runtime_modifications::unchained_integration::game_thread::run_on_game_thread;
use unchained_sdk::Chivalry2::TBL::{ATBLGameState, ATBLPlayerController, ATBLPlayerState};

/// Resolve the recipient on the game thread. Never broadcast if they left.
pub(crate) fn send_player_message(player_id: u64, message: String) {
    run_on_game_thread(move || unsafe {
        let Some(world) = crate::globals().world() else { return };
        let Some(state) = ATBLGameState::from_ptr((*world).game_state) else { return };
        for &ptr in state.player_array.as_slice() {
            let Some(player) = ATBLPlayerState::from_ptr(ptr) else { continue };
            if player.base.player_id as u64 != player_id { continue; }
            let owner = player.base.base.base.owner.cast::<ATBLPlayerController>();
            let Some(controller) = ATBLPlayerController::from_ptr(owner) else { return };
            if controller.base.base.player_state != ptr.cast() { return; }
            let text = InvariantText::new(&message);
            owner.ClientReceiveLocalizedChat(text.as_ptr(), EChatType::ServerSay as u32);
            return;
        }
    });
}

// Helper functions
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
    use unchained_sdk::Chivalry2::TBL::UTBLSystemLibrary;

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
        let game_mode = unsafe { UTBLSystemLibrary::GetTBLGameMode(world.as_uobject()) };
        if game_mode.is_null() {
            return;
        }
        let chat_type_actual = chat_type.unwrap_or(EChatType::AllSay);
        let text = unchained_sdk::Chivalry2::Engine::InvariantText::new(&message);
        unsafe {
            game_mode.BroadcastLocalizedChat(text.as_ptr(), chat_type_actual);
        }
    });
}
