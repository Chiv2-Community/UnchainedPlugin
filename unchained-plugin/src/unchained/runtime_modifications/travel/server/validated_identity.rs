//! Synchronous login authority and account-scoped native reconnects.
use super::super::url::TravelUrl;
use crate::unchained::{
    features::{
        auth::{Playfab, valid_account, server::{self, AdmissionCheck, AdmissionFields, VerifiedAccount}},
        server_browser::{AUTH_UNAVAILABLE, limits::JOIN_OPTIONS_STORAGE_LIMIT},
    },
    tools::hook_globals::{cli_args, globals},
};
use crate::unchained::features::auth::identity::OnlinePlayerId;
use std::{cell::RefCell, time::{Duration, Instant}};
use unchained_sdk::Chivalry2::{
    Engine::{
        AActor, AController, AGameMode, AGameModeBase, APlayerController, FString, FUniqueNetIdRepl, FWeakObjectPtr,
        GUObjectArray, TArray, UObject, UObjectType, UPlayer,
    },
    TBL::{ATBLPlayerController, ATBLPlayerState},
};

pub(super) unsafe fn authorize_login(
    mode: *mut AGameModeBase,
    player: *mut UPlayer,
    remote_role: u32,
    portal: *const FString,
    options: *const FString,
    unique_id: *const FUniqueNetIdRepl,
    error: *mut FString,
) -> *mut APlayerController {
    strace!("Entering Login admission check");
    let (id, account) = match unsafe { prepare_login(player, options) } {
        Ok(id) => id,
        Err(reason) => {
            swarn!("Login admission rejected: {reason}");
            if let Some(error) = unsafe { error.as_mut() } {
                *error = FString::from(reason);
            }
            return std::ptr::null_mut();
        }
    };
    let controller = unsafe { mode.Login(player, remote_role, portal, options, unique_id, error) };
    if controller.is_null() {
        return controller;
    }
    if let Err(reason) = unsafe { assign_verified_identity(controller, &id, account) } {
        swarn!("Login identity assignment failed: {reason}");
        if let Some(error) = unsafe { error.as_mut() } {
            *error = FString::from("Player identity initialization failed.");
        }
        unsafe { controller.cast::<AActor>().Destroy(false, true) };
        return std::ptr::null_mut();
    }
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
    let Some(account) = account.filter(|account| valid_account(account)) else {
        return false;
    };
    // Keep UE's restore/override/reactivation behavior, but never let its
    // network-ID or address/name match cross a verified account boundary.
    let saved = unsafe { std::mem::replace(&mut (*mode).inactive_player_array, TArray::new()) };
    let mut original = Vec::new();
    for candidate in saved.as_slice() {
        let Some(object) = (unsafe { UObject::from_ptr(candidate.cast()) }) else {
            continue;
        };
        let identity = unsafe { object.uobj_cast::<ATBLPlayerState>() }
            .and_then(|state| unsafe { state.playfab_oss_unique_id.to_native_string() });
        let visible = identity.as_deref() == Some(account.as_str());
        original.push((FWeakObjectPtr::new(&object.uobject_base_utility.uobject_base), visible));
        if visible {
            unsafe { (*mode).inactive_player_array.push(*candidate) };
        }
    }
    let restored = unsafe { mode.FindInactivePlayer(controller) };
    // Native reactivation can invoke game code. Do not restore expired objects
    // or assume their addresses still identify the original PlayerStates.
    let array = unsafe { &*GUObjectArray.read() };
    let live_original = original.into_iter().filter_map(|(weak, visible)| {
        let state = unsafe { weak.get_live_ptr(array) }?;
        Some((state.cast(), visible))
    });
    let inactive = unsafe { &mut (*mode).inactive_player_array };
    let native = inactive
        .as_slice()
        .iter()
        .copied()
        .filter(|state| {
            let Some(object) = (unsafe { UObject::from_ptr(state.cast()) }) else {
                return false;
            };
            let weak = FWeakObjectPtr::new(&object.uobject_base_utility.uobject_base);
            unsafe { weak.get_live(array) }.is_some()
        })
        .collect();
    let merged = super::merge_inactive_players(live_original, native);
    inactive.clear();
    for state in merged {
        inactive.push(state);
    }
    restored
}

// Target the RPC's server implementation, not its wrapper or replication.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSetPlatformOSSUniqueId_Implementation, || !cli_args().no_validate_players)]
unsafe fn protect_platform_identity_detour(controller: *mut ATBLPlayerController, id: *const FUniqueNetIdRepl) {
    // Local standalone initialization has no remote owner and stays native.
    if !unsafe { controller.cast::<AActor>().GetNetConnection() }.is_null() {
        let player_id =
            unsafe { (*controller.cast::<AController>()).player_state.as_ref() }.map(|state| state.player_id);
        IdentityRpcAudit::record(player_id);
        return;
    }
    unsafe { controller.ServerSetPlatformOSSUniqueId_Implementation(id) };
}

struct IdentityRpcAudit {
    buckets: [(Option<Instant>, u32); 64],
}

impl IdentityRpcAudit {
    const fn new() -> Self {
        Self { buckets: [(None, 0); 64] }
    }

    fn record(player_id: Option<i32>) {
        // Fixed buckets bound memory and log volume even as players reconnect.
        thread_local! {
            static AUDIT: RefCell<IdentityRpcAudit> = const { RefCell::new(IdentityRpcAudit::new()) };
        }
        if let Some(suppressed) = AUDIT.with_borrow_mut(|audit| audit.observe(player_id, Instant::now())) {
            sinfo!("Blocked client platform identity RPC: player_id={player_id:?} suppressed_in_bucket={suppressed}");
        }
    }

    fn observe(&mut self, player_id: Option<i32>, now: Instant) -> Option<u32> {
        let index = player_id.unwrap_or_default() as usize % self.buckets.len();
        let (last, suppressed) = &mut self.buckets[index];
        if last.is_some_and(|t| now.duration_since(t) < Duration::from_secs(30)) {
            *suppressed = suppressed.saturating_add(1);
            return None;
        }
        *last = Some(now);
        Some(std::mem::take(suppressed))
    }
}

unsafe fn prepare_login(player: *mut UPlayer, options: *const FString) -> Result<(OnlinePlayerId, String), &'static str> {
    use crate::unchained::runtime_modifications::hosting::bans;
    let peer = unsafe { bans::connection_ip(player) }.ok_or("Missing network connection")?;
    let account = unsafe { check_admission(options, AdmissionCheck::Consume, Some(peer)) }?;
    let identity = Playfab::with(|playfab| unsafe { playfab.get_identity() })
        .ok_or("PlayFab identity interface unavailable")?;
    let id = unsafe { identity.create_playfab_player_id(account.as_str()) }
        .ok_or("Unable to create verified PlayFab identity")?;
    Ok((id, account.as_str().to_owned()))
}

pub(super) unsafe fn check_admission(options: *const FString, phase: AdmissionCheck, peer: Option<std::net::IpAddr>) -> Result<VerifiedAccount, &'static str> {
    use crate::unchained::runtime_modifications::hosting::bans;
    use server_browser_client_sdk::admission::AdmissionError;
    let options = unsafe { options.as_ref() }
        .ok_or("Missing login options")?
        .copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT)
        .map_err(|_| "Unable to read login options")?;
    let url = unsafe { TravelUrl::parse(&options) }.ok_or_else(|| server::rejection(AdmissionError::Rejected))?;
    let fields = AdmissionFields {
        account: unsafe { url.playfab_id() }.map_err(server::rejection)?,
        ticket: unsafe { url.ticket() }.map_err(server::rejection)?,
    };
    let registration = globals().registration.lock().map_err(|_| AUTH_UNAVAILABLE)?;
    let lease = registration
        .as_ref()
        .ok_or(AUTH_UNAVAILABLE)?
        .admissions()
        .map_err(|_| AUTH_UNAVAILABLE)?;
    let account = server::check(fields, lease, phase)?;
    drop(registration);
    bans::check(Some(account.as_str()), peer)?;
    Ok(account)
}

unsafe fn assign_verified_identity(
    controller: *mut APlayerController,
    id: &OnlinePlayerId,
    account: String,
) -> Result<(), &'static str> {
    let controller = unsafe { controller.cast::<AController>().as_ref() }.ok_or("Missing player controller")?;
    let state = controller.player_state;
    unsafe { ATBLPlayerState::from_ptr(state) }.ok_or("Missing player state")?;
    unsafe {
        state
            .cast::<ATBLPlayerState>()
            .SetPlayFabOSSUniqueId(id)
    };
    if cli_args().is_server() {
        unsafe { crate::unchained::runtime_modifications::hosting::permissions::remember(state.cast(), account) };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_reports_suppression_per_bucket_when_interval_expires() {
        let mut audit = IdentityRpcAudit::new();
        let now = Instant::now();
        assert_eq!(audit.observe(Some(1), now), Some(0));
        assert_eq!(audit.observe(Some(65), now), None);
        assert_eq!(audit.observe(Some(2), now), Some(0));
        assert_eq!(audit.observe(Some(1), now + Duration::from_secs(30)), Some(1));
        assert_eq!(audit.observe(Some(1), now + Duration::from_secs(60)), Some(0));
    }

    #[test]
    fn login_preparation_rejects_missing_connection() {
        let result = unsafe { prepare_login(std::ptr::null_mut(), std::ptr::null()) };
        assert_eq!(result.err(), Some("Missing network connection"));
    }
}
