//! Signed joins, synchronous login authority, and account-scoped native reconnects.
//! Native identity work stays on the game thread.
use crate::unchained::features::server_browser::limits::*;
use crate::unchained::{
    features::{
        server_browser::{join_options, join_protocol as protocol, playfab_proof},
        tokio_runtime::TOKIO_RUNTIME,
    },
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::hook_globals::{cli_args, globals},
};
use std::sync::atomic::{AtomicU64, Ordering};
use unchained_sdk::Chivalry2::{
    Engine::{
        AActor, AController, AGameMode, AGameModeBase, APlayerController, FString, FUniqueNetIdRepl, FWeakObjectPtr,
        GUObjectArray, TArray, UEngine, UGameplayStatics, ULocalPlayer, UNetConnection, UObject, UObjectBase,
        UObjectType, UPlayer, UWorld, FURL,
    },
    Plugins::OnlineSubsystemPlayFab::IdentityInterop::OnlineIdentity,
    TBL::{ATBLPlayerController, ATBLPlayerState},
};

// Browser travel and native console open meet here, after controller callbacks.
#[unchained_macros_core::bind_func_detour(UEngine::SetClientTravel, || !cli_args().no_validate_players)]
unsafe fn signed_client_travel(engine: *mut UEngine, world: *mut UWorld, url: *const u16, travel_type: u32) {
    let epoch = TRAVEL_EPOCH.fetch_add(1, Ordering::Relaxed) + 1;
    if url.is_null() {
        return unsafe { engine.SetClientTravel(world, url, travel_type) };
    }
    let Ok(raw) = (unsafe { FString::copy_utf16_z_bounded(url, JOIN_OPTIONS_CONTENT_LIMIT) }) else {
        return;
    };
    let Some(parsed) = (unsafe { protocol::destination(&raw) }) else {
        return;
    };
    if parsed.valid == 0 {
        return;
    }
    if parsed
        .host
        .copy_to_string_bounded(HOST_STORAGE_LIMIT)
        .ok()
        .is_some_and(|host| host.is_empty())
        || parsed.host.is_empty()
    {
        super::travel::invalidate_world();
        return unsafe { engine.SetClientTravel(world, url, travel_type) };
    }
    // FURL uses preinit native bindings; only remote identity work requires the
    // later reflected-hook stage. Preserve local travel during engine startup.
    if crate::NATIVE_READY.get() != Some(&true) || world.is_null() || travel_type > 2 {
        return;
    }
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    if controller.is_null() {
        swarn!("Direct join requires a logged-in local player; travel cancelled");
        return;
    }
    unsafe {
        acquire_admission(engine, world, controller, &raw, &parsed, travel_type, epoch);
    }
}

#[unchained_macros_core::bind_func_detour(AGameModeBase::Login, || !cli_args().no_validate_players)]
unsafe fn authorize_login(
    mode: *mut AGameModeBase,
    player: *mut UPlayer,
    remote_role: u32,
    portal: *const FString,
    options: *const FString,
    unique_id: *const FUniqueNetIdRepl,
    error: *mut FString,
) -> *mut APlayerController {
    // Local players/bots do not cross the network admission boundary.
    if player.is_null() || unsafe { ULocalPlayer::from_ptr(player) }.is_some() {
        return unsafe { mode.Login(player, remote_role, portal, options, unique_id, error) };
    }
    let claims = unsafe { UNetConnection::from_ptr(player) }
        .and_then(|_| unsafe { options.as_ref() })
        .and_then(|options| options.copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT).ok())
        .and_then(|options| {
            let registration = globals().registration.lock().ok()?;
            unsafe { registration.as_ref()?.consume_admission_options(&options) }.ok()
        });
    let id = claims
        .as_ref()
        .and_then(|claims| unsafe { OnlineIdentity::get("PlayFab")?.create_player_id(&claims.sub) });
    let Some(id) = id else {
        if let Some(error) = unsafe { error.as_mut() } {
            *error = FString::from("A valid signed browser admission is required.");
        }
        return std::ptr::null_mut();
    };
    let controller = unsafe { mode.Login(player, remote_role, portal, options, unique_id, error) };
    if controller.is_null() {
        return controller;
    }
    let state = unsafe { ATBLPlayerState::from_ptr((*controller.cast::<AController>()).player_state) };
    let Some(state) = state else {
        if let Some(error) = unsafe { error.as_mut() } {
            *error = FString::from("Player identity initialization failed.");
        }
        unsafe { controller.cast::<AActor>().Destroy(false, true) };
        return std::ptr::null_mut();
    };
    unsafe { (state as *const ATBLPlayerState as *mut ATBLPlayerState).SetPlayFabOSSUniqueId(id.as_shared_ptr()) };
    sinfo!("Signed PlayFab admission accepted at Login");
    controller
}

#[unchained_macros_core::bind_func_detour(AGameMode::FindInactivePlayer, || !cli_args().no_validate_players)]
unsafe fn restore_same_account(mode: *mut AGameMode, controller: *mut APlayerController) -> bool {
    if unsafe { controller.cast::<AActor>().GetNetConnection() }.is_null() {
        return unsafe { mode.FindInactivePlayer(controller) };
    }
    // Login assigned this ID before SetPlayer/PostLogin reached the lookup.
    let account = unsafe { ATBLPlayerState::from_ptr((*controller.cast::<AController>()).player_state) }
        .and_then(|state| unsafe { state.playfab_oss_unique_id.to_native_string() });
    let Some(account) = account.filter(|account| join_options::account(account).is_some()) else {
        return false;
    };
    // Keep UE's restore/override/reactivation behavior, but never let its
    // network-ID or address/name match cross a verified account boundary.
    let saved = unsafe { std::mem::replace(&mut (*mode).inactive_player_array, TArray::new()) };
    let mut excluded = Vec::new();
    for candidate in saved.as_slice() {
        let Some(object) = (unsafe { UObject::from_ptr(candidate.cast()) }) else {
            continue;
        };
        let identity = unsafe { object.uobj_cast::<ATBLPlayerState>() }
            .and_then(|state| unsafe { state.playfab_oss_unique_id.to_native_string() });
        if identity.as_deref() == Some(account.as_str()) {
            unsafe { (*mode).inactive_player_array.push(*candidate) };
        } else {
            excluded.push(FWeakObjectPtr::new(&object.uobject_base_utility.uobject_base));
        }
    }
    let restored = unsafe { mode.FindInactivePlayer(controller) };
    // Native reactivation can invoke game code. Do not restore expired objects
    // or assume their addresses still identify the original PlayerStates.
    let array = unsafe { &*GUObjectArray.read() };
    for candidate in excluded {
        if let Some(state) = unsafe { candidate.get_live(array) } {
            unsafe {
                (*mode)
                    .inactive_player_array
                    .push((state as *const UObjectBase).cast_mut().cast())
            };
        }
    }
    restored
}

// Target the RPC's server implementation, not its wrapper or replication.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSetPlatformOSSUniqueId_Implementation)]
unsafe fn protect_platform_identity_detour(
    controller: *mut ATBLPlayerController,
    id: *const unchained_sdk::Chivalry2::Engine::FUniqueNetIdRepl,
) {
    // Local standalone initialization has no remote owner and stays native.
    if !cli_args().no_validate_players && !unsafe { controller.cast::<AActor>().GetNetConnection() }.is_null() {
        sdebug!("Rejected client-originated platform identity RPC");
        return;
    }
    unsafe {
        controller.ServerSetPlatformOSSUniqueId_Implementation(id);
    }
}

pub fn host_hooks_available() -> bool {
    [
        "authorize_login",
        "restore_same_account",
        "protect_platform_identity_detour",
        "suppress_provider_token_rpc",
        "signed_client_travel",
    ]
    .into_iter()
    .all(unchained_macros_core::detour_is_attached)
}

// Block before native RPC routing. A server-side filter would already have
// received the reusable EOS identity proof and would not protect client privacy.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSubmitIdToken, || !cli_args().no_validate_players)]
unsafe fn suppress_provider_token_rpc(_controller: *mut ATBLPlayerController, _token: *const FString) {
    sdebug!("Suppressed native EOS identity-token RPC for validated admission");
}

static TRAVEL_EPOCH: AtomicU64 = AtomicU64::new(0);
static CLIENT_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub(super) fn cancel_pending_admission() {
    TRAVEL_EPOCH.fetch_add(1, Ordering::Relaxed);
}

/// Suspend browser travel, never the engine thread. Native credentials remain
/// client-local; only the account-control challenge goes to the backend.
unsafe fn acquire_admission(
    engine: *mut UEngine,
    world: *mut UWorld,
    controller: *mut APlayerController,
    raw: &str,
    parsed: &FURL,
    travel_type: u32,
    epoch: u64,
) {
    let Some(target) = protocol::target(parsed) else {
        return;
    };
    let options = raw.find('?').map_or("", |index| &raw[index..]);
    let account_key = FString::from("PlayFabId");
    let claimed = if !unsafe { UGameplayStatics::has_option(FString::from(options), &account_key) } {
        let state = unsafe {
            (*controller.cast::<AController>())
                .player_state
                .cast::<ATBLPlayerState>()
                .as_ref()
        };
        let account = state.and_then(|state| unsafe { state.playfab_oss_unique_id.to_native_string() });
        let Some(account) = account.filter(|id| {
            !id.is_empty() && id.len() <= PLAYFAB_ID_CONTENT_LIMIT && id.bytes().all(|b| b.is_ascii_hexdigit())
        }) else {
            swarn!("Direct join requires a local PlayFab identity; travel cancelled");
            return;
        };
        account.to_ascii_uppercase()
    } else {
        let Some(account) = (unsafe { UGameplayStatics::parse_option(FString::from(options), &account_key) })
            .copy_to_string_bounded(PLAYFAB_ID_STORAGE_LIMIT)
            .ok()
            .filter(|account| join_options::account(account).is_some())
        else {
            return;
        };
        account.to_ascii_uppercase()
    };
    let Some(backend) = protocol::trusted_backend(&cli_args().server_browser_backend) else {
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
        let ticket = playfab_proof::issue_admission(&backend, target, &claimed, credential).await;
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
                let Some(url) = protocol::signed_travel(target, &claimed, &ticket) else {
                    swarn!("Validated browser travel exceeds the URL budget; cancelled");
                    return;
                };
                let url = FString::from(url.as_str());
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
