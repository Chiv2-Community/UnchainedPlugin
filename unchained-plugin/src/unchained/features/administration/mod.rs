//! Host moderation and permissions.

use unchained_sdk::Chivalry2::{
    Engine::{ULocalPlayer, UObjectType, UWorld},
    TBL::ATBLPlayerController,
};

mod ban_manager;
pub(crate) use ban_manager::{details, history, summary, Ban, BanKey, BanManager, BanType, Identity};
pub(crate) mod bans;
#[cfg(feature = "server_registration")]
pub(crate) mod command_permissions;
#[cfg(feature = "server_registration")]
mod roles;
#[cfg(feature = "server_registration")]
pub(crate) mod permissions;

/// Standalone games have authority even without a launcher server flag.
/// Call on the game thread with a live controller.
pub(crate) unsafe fn is_local_host(controller: &ATBLPlayerController) -> bool {
    unsafe {
        ULocalPlayer::from_ptr(controller.base.player).is_some()
            && UWorld::from_ptr(controller.base.base.GetWorld())
                .is_some_and(|world| !world.authority_game_mode.is_null())
    }
}
