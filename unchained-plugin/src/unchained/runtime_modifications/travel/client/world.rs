//! Invalidate cached world state during client travel.


use crate::unchained::tools::hook_globals::globals;
use unchained_sdk::Chivalry2::Engine::{APlayerController, ETravelType, FGuid, FString};

#[unchained_macros_core::bind_func_detour(APlayerController::ClientTravelInternal)]
pub(crate) unsafe fn client_travel_internal_detour(
    this: *mut APlayerController,
    url: *mut FString,
    travel_type: ETravelType,
    seamless: bool,
    guid: *mut FGuid,
) {
    // Ordinary validated travel is suspended and resumed at SetClientTravel.
    // Invalidate here only for the seamless path, which does not reach it.
    if cfg!(not(feature = "server_registration"))
        || crate::unchained::tools::hook_globals::cli_args().no_validate_players
        || (seamless && matches!(travel_type, ETravelType::TRAVEL_Relative))
    {
        #[cfg(feature = "server_registration")]
        crate::unchained::features::auth::continuation::cancel_pending_admission();
        globals().invalidate_world();
    }
    unsafe { this.ClientTravelInternal(url, travel_type, seamless, guid) }
}
