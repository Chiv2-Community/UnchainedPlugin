//! Track connection metadata and invalidate world state during travel.

#![allow(c_void_returns)]

use unchained_sdk::Chivalry2::Engine::{APlayerController, FGuid, FString};
use crate::unchained::tools::hook_globals::globals;
use std::ffi::c_void;

#[unchained_macros_core::bind_func_detour(APlayerController::ClientTravelInternal)]
pub(crate) unsafe fn client_travel_internal_detour(
    this: *mut APlayerController,
    url: *mut FString,
    travel_type: u8,
    seamless: bool,
    guid: *mut FGuid,
) -> c_void {
    #[cfg(feature = "server_registration")]
    if unsafe { super::validated_identity::intercept_travel(this, url, travel_type, seamless, guid) } {
        return unsafe { std::mem::zeroed() };
    }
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
    unsafe { this.ClientTravelInternal(url, travel_type, seamless, guid) }
}
