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
    match unsafe { JoinRequest::from_travel_url(url) } {
        None => return,
        Some(request) if request.is_local() => {}
        Some(_) if crate::NATIVE_READY.get() != Some(&true) || world.is_null() || matches!(travel_type, ETravelType::TRAVEL_MAX) => return,
        Some(request) if unsafe { request.matches_native_session() } => {}
        Some(request) => {
            return unsafe { acquire_admission(engine, world, &request) };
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
