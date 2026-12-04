//! Route native travel and suppress provider-token submission.
use crate::unchained::{
    features::auth::{
        continuation::{acquire_admission, cancel_pending_admission},
        JoinRequest, matches_native_session,
    },
    tools::hook_globals::{cli_args, globals},
};
use unchained_sdk::Chivalry2::{
    Engine::{ETravelType, FString, TCHAR, UEngine, UWorld},
    TBL::ATBLPlayerController,
};

#[derive(Debug, PartialEq, Eq)]
enum DestinationSource {
    Explicit,
    ResolveAgainstLastUrl,
    LastUrl,
    Recover,
    Invalid,
}

fn destination_source(travel_type: ETravelType, restart: bool, recovering: bool) -> DestinationSource {
    match travel_type {
        ETravelType::TRAVEL_MAX => DestinationSource::Invalid,
        _ if recovering => DestinationSource::Recover,
        _ if restart => DestinationSource::LastUrl,
        ETravelType::TRAVEL_Absolute => DestinationSource::Explicit,
        ETravelType::TRAVEL_Partial | ETravelType::TRAVEL_Relative => DestinationSource::ResolveAgainstLastUrl,
    }
}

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
    let source = destination_source(travel_type, restart, recovering);
    let ready = crate::NATIVE_READY.get() == Some(&true) && !world.is_null();
    let (local, target) = match source {
        DestinationSource::Recover => (true, None),
        DestinationSource::Explicit => (explicit.is_local(), explicit.target()),
        DestinationSource::LastUrl if ready => {
            // Browse replaces a restart URL with LastURL itself.
            let Some(base) = (unsafe { engine.LastURLFromWorld(world).as_ref() }) else { return };
            (JoinRequest::url_is_local(base), JoinRequest::url_target(base))
        }
        DestinationSource::ResolveAgainstLastUrl if ready => {
            let base = unsafe { engine.LastURLFromWorld(world) };
            let Some(resolved) = (unsafe { JoinRequest::resolve(&raw, base, travel_type) }) else { return };
            (resolved.is_local(), resolved.target())
        }
        _ => return,
    };
    if !local {
        if !ready {
            return;
        }
        let Some(target) = target else {
            swarn!("Aborting: invalid join destination");
            return;
        };
        // Only an explicitly carried ticket can be reused, never one inherited from LastURL.
        if source == DestinationSource::LastUrl || !unsafe { matches_native_session(&explicit, target) } {
            return unsafe { acquire_admission(engine, world, target, &explicit) };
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

#[cfg(test)]
mod tests {
    use super::{destination_source, DestinationSource};
    use super::ETravelType::*;

    #[test]
    fn native_travel_type_selects_the_url_base() {
        assert_eq!(destination_source(TRAVEL_Absolute, false, false), DestinationSource::Explicit);
        for mode in [TRAVEL_Partial, TRAVEL_Relative] {
            assert_eq!(destination_source(mode, false, false), DestinationSource::ResolveAgainstLastUrl);
        }
    }

    #[test]
    fn browse_restart_uses_the_last_url_but_recovery_stays_native() {
        assert_eq!(destination_source(TRAVEL_Absolute, true, false), DestinationSource::LastUrl);
        assert_eq!(destination_source(TRAVEL_Relative, true, true), DestinationSource::Recover);
    }
}
