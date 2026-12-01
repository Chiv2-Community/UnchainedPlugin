//! Synchronous login authority and account-scoped native reconnects.
use crate::unchained::{
    features::server_browser::{join_request::JoinRequest, limits::JOIN_OPTIONS_STORAGE_LIMIT},
    tools::hook_globals::{cli_args, globals},
};
use unchained_sdk::Chivalry2::{
    Engine::{
        AActor, AController, AGameMode, AGameModeBase, APlayerController, FString, FUniqueNetIdRepl, FWeakObjectPtr,
        GUObjectArray, TArray, ULocalPlayer, UNetConnection, UObject, UObjectBase, UObjectType, UPlayer,
    },
    Plugins::OnlineSubsystemPlayFab::IdentityInterop::OnlineIdentity,
    TBL::{ATBLPlayerController, ATBLPlayerState},
};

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
            let admissions = registration.as_ref()?.admissions().ok()?;
            let request = unsafe { JoinRequest::parse(&options) }?;
            unsafe { request.consume(admissions) }.ok()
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
    let Some(account) = account.filter(|account| JoinRequest::valid_account(account)) else {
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
unsafe fn protect_platform_identity_detour(controller: *mut ATBLPlayerController, id: *const FUniqueNetIdRepl) {
    // Local standalone initialization has no remote owner and stays native.
    if !cli_args().no_validate_players && !unsafe { controller.cast::<AActor>().GetNetConnection() }.is_null() {
        sdebug!("Rejected client-originated platform identity RPC");
        return;
    }
    unsafe { controller.ServerSetPlatformOSSUniqueId_Implementation(id) };
}

pub fn host_hooks_available() -> bool {
    [
        "authorize_login",
        "restore_same_account",
        "protect_platform_identity_detour",
        "suppress_provider_token_rpc",
        "signed_client_travel",
        "acquire_native_join_ticket",
    ]
    .into_iter()
    .all(unchained_macros_core::detour_is_attached)
}
