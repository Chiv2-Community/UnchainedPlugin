//! Bridge host-managed roles to native player accounts.
use crate::unchained::{
    features::administration::permissions::{self, Permissions},
    tools::hook_globals::cli_args,
};
use std::{cell::RefCell, sync::Arc};
use unchained_sdk::Chivalry2::{
    Engine::{FString, FWeakObjectPtr, GUObjectArray, TArray, UObject},
    TBL::{ATBLPlayerState, TBLOnlineAccount::FTBLOnlineAccount},
};

thread_local! {
    static PLAYERS: RefCell<Vec<(FWeakObjectPtr, String)>> = const { RefCell::new(Vec::new()) };
    static APPLIED: RefCell<Option<Arc<Permissions>>> = const { RefCell::new(None) };
}

fn tracked_account(player: *const ATBLPlayerState) -> Option<String> {
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow(|players| {
        players.iter().find_map(|(weak, id)| {
            (unsafe { weak.get_live_ptr(objects) }?.cast_const().cast() == player).then(|| id.clone())
        })
    })
}

pub(crate) unsafe fn remember(player: *mut ATBLPlayerState, account: String) {
    let Some(object) = (unsafe { UObject::from_ptr(player.cast()) }) else {
        return;
    };
    let account = account.to_ascii_uppercase();
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow_mut(|players| {
        players.retain(|(weak, _)| {
            unsafe { weak.get_live_ptr(objects) }.is_some_and(|p| p.cast::<ATBLPlayerState>() != player)
        });
        players.push((
            FWeakObjectPtr::new(&object.uobject_base_utility.uobject_base),
            account.clone(),
        ));
    });
    unsafe {
        (*player).online_account.access_groups = native_groups(permissions::snapshot().as_deref(), Some(&account))
    };
}

fn native_groups(grants: Option<&Permissions>, id: Option<&str>) -> TArray<FString> {
    let mut native = TArray::new();
    if let Some((grants, id)) = grants.zip(id) {
        for group in grants.effective_roles(id) {
            native.push(FString::from(group.as_str()));
        }
    }
    native
}

#[unchained_macros_core::bind_func_detour(FTBLOnlineAccount::OnLoaded, || cli_args().is_server())]
unsafe fn on_loaded(account: *mut FTBLOnlineAccount, _groups: *const TArray<FString>, owned_apps: *const TArray<i32>) {
    let player = unsafe { (*account).player_state }.cast::<ATBLPlayerState>();
    let verified = tracked_account(player);
    let groups = native_groups(permissions::snapshot().as_deref(), verified.as_deref());
    let owner = unsafe { UObject::from_ptr(player.cast()) }
        .map(|object| FWeakObjectPtr::new(&object.uobject_base_utility.uobject_base));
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
    let Some(next) = permissions::snapshot() else { return };
    if !APPLIED.with_borrow_mut(|last| {
        if last.as_ref().is_some_and(|value| Arc::ptr_eq(value, &next)) {
            return false;
        }
        *last = Some(Arc::clone(&next));
        true
    }) {
        return;
    }
    let objects = unsafe { &*GUObjectArray.read() };
    PLAYERS.with_borrow_mut(|players| {
        players.retain(|(weak, id)| {
            let Some(player) = (unsafe { weak.get_live_ptr(objects) }) else {
                return false;
            };
            let player = player.cast::<ATBLPlayerState>();
            unsafe { (*player).online_account.access_groups = native_groups(Some(&next), Some(id)) };
            true
        })
    });
}

pub(crate) fn handle_chat(player: &ATBLPlayerState, message: &str) -> bool {
    crate::unchained::modules::administration_roles::handle_chat(message, || tracked_account(player))
}
