//! Route native travel and suppress provider-token submission.
use super::{
    super::url::{Destination, TravelUrl},
    continuation::{acquire_admission, can_start, cancel_pending_admission},
    native_ticket::matches_native_session,
};
use crate::unchained::tools::hook_globals::{cli_args, globals};
use unchained_sdk::Chivalry2::{
    Engine::{ETravelType, FString, TCHAR, UEngine, UWorld},
    TBL::ATBLPlayerController,
};

// Before initialization there is no safe LastURL to consult. Accept absolute
// package names only; link files and restart can redirect a local-looking URL.
fn startup_local(raw: &str, travel_type: ETravelType) -> bool {
    if !matches!(travel_type, ETravelType::TRAVEL_Absolute) {
        return false;
    }
    let mut parts = raw.split('?');
    let map = parts.next().unwrap_or("");
    let map = map.strip_prefix('/').unwrap_or(map);
    map.split('/').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        && !parts.any(|option| option.split('=').next().unwrap_or("").eq_ignore_ascii_case("restart"))
        && !raw.contains('#')
}

// Browser travel and native console open meet here, after controller callbacks.
#[unchained_macros_core::bind_func_detour(UEngine::SetClientTravel, || !cli_args().no_validate_players)]
unsafe fn signed_client_travel(engine: *mut UEngine, world: *mut UWorld, url: *const TCHAR, travel_type: ETravelType) {
    let Some(raw) = (unsafe { TravelUrl::read_travel_url(url) }) else { return };
    if !crate::RuntimeStartup::native_ready() {
        if startup_local(&raw, travel_type) {
            unsafe { engine.SetClientTravel(world, url, travel_type) };
        } else {
            swarn!("Cannot start travel until player admission is ready.");
        }
        return;
    }
    unchained_sdk::macros::require_game_thread!();
    if world.is_null() || matches!(travel_type, ETravelType::TRAVEL_MAX) {
        return;
    }
    let base = if matches!(travel_type, ETravelType::TRAVEL_Absolute) {
        std::ptr::null()
    } else {
        unsafe { engine.LastURLFromWorld(world) }
    };
    let Some(effective) = (unsafe { TravelUrl::resolve(&raw, base, travel_type) }) else { return };
    let recovering = unsafe { effective.has_option("failed") || effective.has_option("closed") };
    let restart = !recovering && unsafe { effective.has_option("restart") };
    let destination = if recovering {
        Destination::Local
    } else if restart {
        // Browse replaces a restart URL with LastURL itself.
        let Some(last) = (unsafe { engine.LastURLFromWorld(world).as_ref() }) else { return };
        Destination::from_url(last)
    } else {
        effective.destination()
    };
    match destination {
        Destination::Local => cancel_pending_admission(),
        Destination::Invalid => {
            swarn!("Aborting: invalid join destination");
            return;
        }
        Destination::Remote(target) => {
            if !can_start() {
                return;
            }
            let explicit = if restart {
                // Only the selected endpoint survives restart, never either URL's options.
                let Some(fresh) = (unsafe { TravelUrl::parse(&target.to_string()) }) else { return };
                fresh
            } else if matches!(travel_type, ETravelType::TRAVEL_Absolute) {
                effective
            } else {
                let Some(explicit) = (unsafe { TravelUrl::parse(&raw) }) else { return };
                explicit
            };
            // Only an explicitly carried ticket can be reused, never one inherited from LastURL.
            if !unsafe { matches_native_session(&explicit, target) } {
                return unsafe { acquire_admission(engine, world, target, explicit) };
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

#[cfg(test)]
mod tests {
    use super::*;
    use ETravelType::*;

    #[test]
    fn startup_travel_must_be_unambiguously_local() {
        assert!(startup_local("Frontend?Password=local?rcon?startup", TRAVEL_Absolute));
        assert!(startup_local("/Game/Maps/Frontend", TRAVEL_Absolute));
        for url in ["127.0.0.1:7777", "[::1]", "unreal://server", "link.unreal",
                    "?restart", "Frontend?ReStart=1", "//host/map"] {
            assert!(!startup_local(url, TRAVEL_Absolute));
        }
        assert!(!startup_local("Frontend", TRAVEL_Relative));
        assert!(!startup_local("Frontend", TRAVEL_Partial));
    }

}
