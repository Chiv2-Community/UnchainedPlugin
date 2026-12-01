//! Acquire fresh admission at the shared browser/direct-IP travel boundary.
use crate::unchained::{
    features::{
        server_browser::{join_request::JoinRequest, limits::*},
        tokio_runtime::TOKIO_RUNTIME,
    },
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::hook_globals::{cli_args, globals},
};
use std::sync::atomic::{AtomicU64, Ordering};
use unchained_sdk::Chivalry2::{
    Engine::{
        AController, APlayerController, FString, FWeakObjectPtr, GUObjectArray, UEngine, UGameplayStatics, UObjectBase,
        UWorld,
    },
    Plugins::OnlineSubsystemPlayFab::IdentityInterop::OnlineIdentity,
    TBL::{ATBLPlayerController, ATBLPlayerState},
};

// Browser travel and native console open meet here, after controller callbacks.
#[unchained_macros_core::bind_func_detour(UEngine::SetClientTravel, || !cli_args().no_validate_players)]
unsafe fn signed_client_travel(engine: *mut UEngine, world: *mut UWorld, url: *const u16, travel_type: u32) {
    super::native_ticket::cancel();
    let epoch = TRAVEL_EPOCH.fetch_add(1, Ordering::Relaxed) + 1;
    if url.is_null() {
        return unsafe { engine.SetClientTravel(world, url, travel_type) };
    }
    let Ok(raw) = (unsafe { FString::copy_utf16_z_bounded(url, JOIN_OPTIONS_CONTENT_LIMIT) }) else {
        return;
    };
    let Some(request) = (unsafe { JoinRequest::parse(&raw) }) else {
        return;
    };
    if request.is_local() {
        super::travel::invalidate_world();
        return unsafe { engine.SetClientTravel(world, url, travel_type) };
    }
    // Preserve local travel during engine startup; remote work needs reflected hooks.
    if crate::NATIVE_READY.get() != Some(&true) || world.is_null() || travel_type > 2 {
        return;
    }
    // Only reuse the ticket owned by the current native join, never an arbitrary
    // URL field or a stale auth attribute from another session.
    if unsafe { super::native_ticket::owns_admission(&request) } {
        let Some(url) = (unsafe { request.to_url() }) else {
            return;
        };
        super::travel::invalidate_world();
        return unsafe { engine.SetClientTravel(world, url.as_ptr(), travel_type) };
    }
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    if controller.is_null() {
        swarn!("Direct join requires a logged-in local player; travel cancelled");
        return;
    }
    unsafe { acquire_admission(engine, world, controller, &request, travel_type, epoch) };
}

// Block before native RPC routing; a host filter would already receive the proof.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSubmitIdToken, || !cli_args().no_validate_players)]
unsafe fn suppress_provider_token_rpc(_controller: *mut ATBLPlayerController, _token: *const FString) {
    sdebug!("Suppressed native EOS identity-token RPC for validated admission");
}

pub(super) fn cancel_pending_admission() {
    TRAVEL_EPOCH.fetch_add(1, Ordering::Relaxed);
    super::native_ticket::cancel();
}

static TRAVEL_EPOCH: AtomicU64 = AtomicU64::new(0);
pub(super) static CLIENT_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub(super) unsafe fn local_account() -> Option<String> {
    let world = globals().world()?;
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    let controller = unsafe { controller.cast::<AController>().as_ref() }?;
    let state = unsafe { controller.player_state.cast::<ATBLPlayerState>().as_ref() }?;
    let account = unsafe { state.playfab_oss_unique_id.to_native_string() }?;
    JoinRequest::valid_account(&account).then(|| account.to_ascii_uppercase())
}

pub(super) async fn issue_admission(
    backend: &str,
    target: std::net::SocketAddr,
    claimed: &str,
    credential: &str,
) -> Option<String> {
    let result = server_browser_client_sdk::playfab::issue_admission(backend, target, claimed, credential).await?;
    if !result.cleanup_verified {
        swarn!("PlayFab join-proof cleanup could not be confirmed; a public commitment may remain");
    }
    sinfo!(
        "PlayFab account-control proof completed: grant={} cleanup_verified={}",
        result.ticket.is_some(),
        result.cleanup_verified
    );
    result.ticket
}

/// Suspend browser travel, never the engine thread. Credentials remain client-local.
unsafe fn acquire_admission(
    engine: *mut UEngine,
    world: *mut UWorld,
    controller: *mut APlayerController,
    request: &JoinRequest,
    travel_type: u32,
    epoch: u64,
) {
    let Some(target) = request.target() else {
        return;
    };
    let claimed = match unsafe { request.playfab_id() } {
        Err(_) => return,
        Ok(Some(account)) => account.to_ascii_uppercase(),
        Ok(None) => {
            let state = unsafe {
                (*controller.cast::<AController>())
                    .player_state
                    .cast::<ATBLPlayerState>()
                    .as_ref()
            };
            let account = state.and_then(|state| unsafe { state.playfab_oss_unique_id.to_native_string() });
            let Some(account) = account.filter(|id| JoinRequest::valid_account(id)) else {
                swarn!("Direct join requires a local PlayFab identity; travel cancelled");
                return;
            };
            account.to_ascii_uppercase()
        }
    };
    let Some(backend) = server_browser_client_sdk::playfab::trusted_backend(&cli_args().server_browser_backend) else {
        swarn!("Game identity trust configuration rejected; browser travel cancelled");
        return;
    };
    let Ok(permit) = CLIENT_SLOT.try_acquire() else {
        swarn!("Game identity request already pending; browser travel cancelled");
        return;
    };
    let Some(object) = (unsafe { controller.cast::<UObjectBase>().as_ref() }) else {
        return;
    };
    let weak = FWeakObjectPtr::new(object);
    let engine = FWeakObjectPtr::new(unsafe { &*engine.cast::<UObjectBase>() });
    let world = FWeakObjectPtr::new(unsafe { &*world.cast::<UObjectBase>() });
    let Some(credential) =
        (unsafe { OnlineIdentity::get("PlayFab") }).and_then(|identity| unsafe { identity.auth_token() })
    else {
        swarn!("Native game credential unavailable; browser travel cancelled");
        return;
    };
    drop(TOKIO_RUNTIME.spawn(async move {
        let ticket = issue_admission(&backend, target, &claimed, &credential).await;
        run_on_game_thread(move || {
            let _permit = permit;
            if TRAVEL_EPOCH.load(Ordering::Relaxed) != epoch {
                sinfo!("Validated browser travel superseded by a newer travel request");
                return;
            }
            let Some(ticket) = ticket else {
                swarn!("Game identity verification failed; browser travel cancelled");
                return;
            };
            unsafe {
                let array = &*GUObjectArray.read();
                if weak.get_live(array).is_none() {
                    return;
                }
                let Some(world) = world.get_live(array) else {
                    return;
                };
                let Some(engine) = engine.get_live(array) else {
                    return;
                };
                if globals()
                    .world()
                    .map(|world| world.cast::<UObjectBase>() as *const UObjectBase)
                    != Some(world as *const UObjectBase)
                {
                    return;
                }
                let Some(url) = JoinRequest::signed(target, &claimed, &ticket).and_then(|request| request.to_url())
                else {
                    swarn!("Validated browser travel exceeds the URL budget; cancelled");
                    return;
                };
                sinfo!("Resuming validated client travel");
                super::travel::invalidate_world();
                // Resume the same endpoint through its original trampoline.
                (engine as *const UObjectBase as *mut UEngine).SetClientTravel(
                    world as *const UObjectBase as *mut UWorld,
                    url.as_ptr(),
                    travel_type,
                );
            }
        });
    }));
}
