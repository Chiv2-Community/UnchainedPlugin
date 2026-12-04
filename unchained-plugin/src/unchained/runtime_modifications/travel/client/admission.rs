//! Route native travel and suppress provider-token submission.
use crate::unchained::{
    features::auth::{
        continuation::{acquire_admission, cancel_pending_admission},
        JoinRequest,
    },
    tools::hook_globals::{cli_args, globals},
};
use unchained_sdk::Chivalry2::{
    Engine::{ETravelType, FString, TCHAR, UEngine, UWorld},
    TBL::ATBLPlayerController,
};

// Browser travel and native console open meet here, after controller callbacks.
#[unchained_macros_core::bind_func_detour(UEngine::SetClientTravel, || !cli_args().no_validate_players)]
unsafe fn signed_client_travel(engine: *mut UEngine, world: *mut UWorld, url: *const TCHAR, travel_type: ETravelType) {
    cancel_pending_admission();
    if url.is_null() {
        return unsafe { engine.SetClientTravel(world, url, travel_type) };
    }
    let Some(raw) = (unsafe { JoinRequest::read_travel_url(url) }) else { return };
    let Some(explicit) = (unsafe { JoinRequest::parse(&raw) }) else { return };
    let restart = unsafe { explicit.has_option("restart") };
    let recovering = unsafe { explicit.has_option("failed") || explicit.has_option("closed") };
    if !recovering && (restart || !matches!(travel_type, ETravelType::TRAVEL_Absolute) || !explicit.is_local()) {
        if crate::NATIVE_READY.get() != Some(&true) || world.is_null() || matches!(travel_type, ETravelType::TRAVEL_MAX) {
            return;
        }
        let (local, target) = if restart || !matches!(travel_type, ETravelType::TRAVEL_Absolute) {
            let base = unsafe { engine.LastURLFromWorld(world) };
            if restart {
                // Browse replaces a restart URL with LastURL itself.
                let Some(base) = (unsafe { base.as_ref() }) else { return };
                (JoinRequest::url_is_local(base), JoinRequest::url_target(base))
            } else {
                let Some(resolved) = (unsafe { JoinRequest::resolve(&raw, base, travel_type) }) else { return };
                (resolved.is_local(), resolved.target())
            }
        } else {
            (explicit.is_local(), explicit.target())
        };
        if !local {
            let Some(target) = target else {
                swarn!("Aborting: invalid join destination");
                return;
            };
            // Only an explicitly carried ticket can be reused, never one inherited from LastURL.
            if restart || explicit.target() != Some(target) || !unsafe { explicit.matches_native_session() } {
                return unsafe { acquire_admission(engine, world, target, &explicit) };
            }
        }
    }
    globals().invalidate_world();
    unsafe { engine.SetClientTravel(world, url, travel_type) };
}

// Block before native RPC routing; a host filter would already receive the proof.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSubmitIdToken, || !cli_args().no_validate_players)]
unsafe fn suppress_provider_token_rpc(_controller: *mut ATBLPlayerController, _token: *const FString) {
    sdebug!("Suppressed native EOS identity-token RPC for validated admission");
}
