//! Track connection metadata and invalidate world state during travel.

#![allow(c_void_returns)]

use crate::unchained::tools::hook_globals::globals;
use std::ffi::c_void;
use unchained_sdk::Chivalry2::Engine::{APlayerController, FGuid, FString};

#[unchained_macros_core::bind_func_detour(APlayerController::ClientTravelInternal)]
pub(crate) unsafe fn client_travel_internal_detour(
    this: *mut APlayerController,
    url: *mut FString,
    travel_type: u8,
    seamless: bool,
    guid: *mut FGuid,
) -> c_void {
    // Ordinary validated travel is suspended and resumed at SetClientTravel.
    // Invalidate here only for the seamless path, which does not reach it.
    if cfg!(not(feature = "server_registration"))
        || crate::unchained::tools::hook_globals::cli_args().no_validate_players
        || (seamless && travel_type == 2)
    {
        #[cfg(feature = "server_registration")]
        super::validated_identity::cancel_pending_admission();
        invalidate_world();
    }
    unsafe { this.ClientTravelInternal(url, travel_type, seamless, guid) }
}

pub(crate) fn invalidate_world() {
    let previous_world = globals().world();
    globals().set_world(std::ptr::null_mut());
    match previous_world {
        Some(world) => swarn!(
            "map travel started; invalidated globals.world ({:p}) and skipping world-dependent operations until post-load world is set", world
        ),
        None => sdebug!("map travel started with globals.world already None; world-dependent operations remain skipped until post-load world is set"),
    }
    // Native travel options can contain bearer admissions. Never log the URL,
    // parsed fields, or deserialization errors containing its contents.
}
