//! Bridge host-managed roles to native player accounts.
use crate::unchained::{
    events::models::RolePrincipal,
    features::{
        administration::{is_local_host, permissions::{self, Permissions}},
        native_chat::player_controller,
    },
    tools::hook_globals::cli_args,
};
use std::{cell::RefCell, sync::Arc};
use unchained_sdk::Chivalry2::{
    Engine::{FString, FWeakObjectPtr, GUObjectArray, TArray, UObject, UObjectType},
    TBL::{ATBLPlayerState, TBLOnlineAccount::FTBLOnlineAccount},
};

thread_local! {
    static PLAYERS: RefCell<Vec<(FWeakObjectPtr, RolePrincipal)>> = const { RefCell::new(Vec::new()) };
    static APPLIED: RefCell<Option<Arc<Permissions>>> = const { RefCell::new(None) };
}

fn local_host(player: &ATBLPlayerState) -> bool {
    unsafe { player_controller(player).is_some_and(|owner| is_local_host(&*owner)) }
}

pub(crate) fn principal(player: &ATBLPlayerState) -> Option<RolePrincipal> {
    if local_host(player) {
        return Some(RolePrincipal::LocalHost);
    }
    if !cli_args().is_server() {
        return None;
    }
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow(|players| {
        players.iter().find_map(|(weak, principal)| {
            let RolePrincipal::Account(_) = principal else { return None };
            std::ptr::eq(unsafe { weak.get_live_ptr(objects) }?.cast(), player).then(|| principal.clone())
        })
    })
}

pub(crate) unsafe fn remember(player: *mut ATBLPlayerState, account: String) {
    let Some(object) = (unsafe { UObject::from_ptr(player.cast()) }) else { return };
    let principal = RolePrincipal::Account(account.to_ascii_uppercase());
    let groups = native_groups(&permissions::snapshot(), Some(&principal));
    track(object, principal);
    unsafe { (*player).online_account.access_groups = groups };
}

fn track(object: &UObject, principal: RolePrincipal) {
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow_mut(|players| {
        players.retain(|(weak, _)| {
            unsafe { weak.get_live_ptr(objects) }.is_some_and(|p| !std::ptr::eq(p.cast(), object))
        });
        players.push((
            FWeakObjectPtr::new(&object.uobject_base_utility.uobject_base),
            principal,
        ));
    });
}

fn native_groups(grants: &Permissions, principal: Option<&RolePrincipal>) -> TArray<FString> {
    let mut native = TArray::new();
    if let Some(principal) = principal {
        for group in grants.roles_for(principal) {
            native.push(FString::from(group.as_str()));
        }
    }
    native
}

#[unchained_macros_core::bind_func_detour(FTBLOnlineAccount::OnLoaded)]
unsafe fn on_loaded(account: *mut FTBLOnlineAccount, original: *const TArray<FString>, owned_apps: *const TArray<i32>) {
    let player = unsafe { (*account).player_state }.cast::<ATBLPlayerState>();
    let verified = unsafe { ATBLPlayerState::from_ptr(player) }.and_then(principal);
    let object = unsafe { UObject::from_ptr(player.cast()) };
    match (cli_args().is_server(), &verified) {
        (false, None) => return unsafe { account.OnLoaded(original, owned_apps) },
        (true, Some(RolePrincipal::LocalHost)) => {
            if let Some(object) = object {
                track(object, RolePrincipal::LocalHost);
            }
        }
        _ => {}
    }
    let groups = native_groups(&permissions::snapshot(), verified.as_ref());
    let owner = object.map(|object| FWeakObjectPtr::new(&object.uobject_base_utility.uobject_base));
    unsafe { account.OnLoaded(&groups, owned_apps) };
    // Keep host-defined groups if native completion added its own defaults.
    let objects = unsafe { &*GUObjectArray.read() };
    if let Some(player) = owner.and_then(|owner| unsafe { owner.get_live_ptr(objects) }) {
        if account == unsafe { &raw mut (*player.cast::<ATBLPlayerState>()).online_account } {
            unsafe { (*account).access_groups = groups };
        }
    }
}

pub(crate) fn apply_reload() {
    let next = permissions::snapshot();
    if !APPLIED.with_borrow_mut(|last| {
        if last.as_ref().is_some_and(|value| Arc::ptr_eq(value, &next)) {
            return false;
        }
        *last = Some(Arc::clone(&next));
        true
    }) {
        return;
    }
    sdebug!("Applying updated permissions to connected players");
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow_mut(|players| {
        players.retain(|(weak, principal)| {
            let Some(player) = (unsafe { weak.get_live_ptr(objects) }) else {
                return false;
            };
            let player = player.cast::<ATBLPlayerState>();
            let active = !matches!(principal, RolePrincipal::LocalHost) || local_host(unsafe { &*player });
            unsafe { (*player).online_account.access_groups = native_groups(&next, active.then_some(principal)) };
            active
        })
    });
}
