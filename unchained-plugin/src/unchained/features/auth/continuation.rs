//! Complete SDK admission on the game thread for direct travel or a native join.
use super::{client::controller_account, AdmissionProof, JoinRequest};
use crate::unchained::{
    features::tokio_runtime::TOKIO_RUNTIME,
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread, tools::hook_globals::globals,
};
use std::{cell::RefCell, net::SocketAddr};
use unchained_sdk::Chivalry2::{
    Engine::{ETravelType, FWeakObjectPtr, GUObjectArray, UEngine, UGameplayStatics, UObjectBase, UWorld},
    Plugins::OnlineSubsystemPlayFab::OnlineSessionInterfacePlayFab::SessionJoinDelegate,
};

thread_local! {
    // Native delegate copies must be used and dropped on the game thread.
    static PENDING: RefCell<Pending> = const { RefCell::new(Pending::Idle) };
}

pub(crate) fn cancel_pending_admission() {
    unchained_sdk::macros::require_game_thread!();
    if let Some(Pending::Native(delegate)) = cancel_pending() {
        unsafe { delegate.complete(None) };
    }
}

fn cancel_pending() -> Option<Pending> {
    PENDING.with_borrow_mut(|pending| match pending {
        Pending::Travel(_) | Pending::Native(_) => Some(std::mem::replace(pending, Pending::Cancelled)),
        _ => None,
    })
}

pub(crate) fn shutdown() {
    unchained_sdk::macros::require_game_thread!();
    close_pending();
}

fn close_pending() {
    let previous = PENDING.replace(Pending::Closed);
    // Drop the owned delegate before Unreal teardown, without invoking its callback.
    drop(previous);
}

fn take_pending() -> Option<Pending> {
    PENDING.with_borrow_mut(|pending| {
        if matches!(pending, Pending::Closed) {
            None
        } else {
            Some(std::mem::take(pending))
        }
    })
}

#[derive(Default)]
enum Pending {
    #[default]
    Idle,
    Travel(PreparedTravel),
    Native(SessionJoinDelegate),
    // The SDK still needs to finish cleaning up this account's proof.
    Cancelled,
    Closed,
}

impl Pending {
    fn reserve(self) -> bool {
        PENDING.with_borrow_mut(|slot| {
            if !matches!(slot, Pending::Idle) {
                swarn!("Admission acquisition already pending");
                return false;
            }
            *slot = self;
            true
        })
    }
}

/// # Safety
/// The delegate must be owned by the game thread and dropped there.
pub(crate) unsafe fn start_native(
    proof: AdmissionProof,
    delegate: SessionJoinDelegate,
    create_request: impl FnOnce() -> bool,
) {
    unchained_sdk::macros::require_game_thread!();
    if !Pending::Native(delegate).reserve() {
        return;
    }
    if !create_request() {
        drop(take_pending());
        return;
    }
    spawn_proof(proof);
}

fn spawn_proof(proof: AdmissionProof) {
    drop(TOKIO_RUNTIME.spawn(async move {
        let ticket = proof.request_join_ticket().await;
        run_on_game_thread(move || finish_proof(ticket.as_deref()));
    }));
}

fn finish_proof(ticket: Option<&str>) {
    unchained_sdk::macros::require_game_thread!();
    match take_pending() {
        Some(Pending::Travel(travel)) => {
            let Some(ticket) = ticket else { return };
            if let Err(error) = unsafe { travel.resume(ticket) } {
                swarn!("Aborting: {error}");
            }
        }
        Some(Pending::Native(delegate)) => {
            strace!("Completing native join-ticket acquisition: granted={}", ticket.is_some());
            unsafe { delegate.complete(ticket) };
        }
        _ => {}
    }
}

struct PreparedTravel {
    target: SocketAddr,
    account: String,
    destination_password: Option<String>,
    controller: FWeakObjectPtr,
    engine: FWeakObjectPtr,
    world: FWeakObjectPtr,
}

impl PreparedTravel {
    unsafe fn resume(self, ticket: &str) -> Result<(), &'static str> {
        let array = unsafe { &*GUObjectArray.read() };
        unsafe { self.controller.get_live(array) }.ok_or("Local controller is no longer live")?;
        let world = unsafe { self.world.get_live_ptr(array) }.ok_or("Travel world is no longer live")?;
        let engine = unsafe { self.engine.get_live_ptr(array) }.ok_or("Engine is no longer live")?;
        if globals().world() != Some(world.cast()) {
            return Err("Travel world is no longer current");
        }
        let url = unsafe {
            JoinRequest::signed_url(self.target, &self.account, ticket, self.destination_password.as_deref())
        }
        .ok_or("Unable to construct validated travel URL")?;
        sinfo!("Resuming validated client travel");
        globals().invalidate_world();
        // This fresh signed URL must not inherit options from LastURL.
        unsafe {
            engine
                .cast::<UEngine>()
                .SetClientTravel(world.cast(), url.as_ptr(), ETravelType::TRAVEL_Absolute);
        }
        Ok(())
    }
}

unsafe fn prepare_travel(
    engine: *mut UEngine,
    world: *mut UWorld,
    target: SocketAddr,
    request: &JoinRequest,
) -> Result<(PreparedTravel, AdmissionProof), &'static str> {
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    let claimed = match unsafe { request.playfab_id() }.map_err(|_| "Invalid PlayFab account")? {
        Some(account) => account.to_ascii_uppercase(),
        None => unsafe { controller_account(controller) }.ok_or("Local PlayFab account unavailable")?,
    };
    let controller =
        FWeakObjectPtr::new(unsafe { controller.cast::<UObjectBase>().as_ref() }.ok_or("Missing local controller")?);
    let engine = FWeakObjectPtr::new(unsafe { engine.cast::<UObjectBase>().as_ref() }.ok_or("Missing engine")?);
    let world = FWeakObjectPtr::new(unsafe { world.cast::<UObjectBase>().as_ref() }.ok_or("Missing world")?);
    let proof = AdmissionProof::new(target, &claimed)?;
    Ok((
        PreparedTravel {
            target,
            account: claimed,
            destination_password: unsafe { request.destination_password() }
                .map_err(|_| "Invalid destination password")?,
            controller,
            engine,
            world,
        },
        proof,
    ))
}

/// Suspend browser travel, never the engine thread. Credentials remain client-local.
pub(crate) unsafe fn acquire_admission(
    engine: *mut UEngine,
    world: *mut UWorld,
    target: SocketAddr,
    request: &JoinRequest,
) {
    unchained_sdk::macros::require_game_thread!();
    let (travel, proof) = match unsafe { prepare_travel(engine, world, target, request) } {
        Ok(travel) => travel,
        Err(error) => {
            swarn!("Aborting: {error}");
            return;
        }
    };
    if Pending::Travel(travel).reserve() {
        spawn_proof(proof);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn travel() -> Pending {
        // Inert weak handles (integer fields only); the travel must never resume.
        let weak = unsafe { std::mem::zeroed() };
        Pending::Travel(PreparedTravel {
            target: ([127, 0, 0, 1], 7777).into(),
            account: "ABC".into(),
            destination_password: Some("fixture".into()),
            controller: weak,
            world: weak,
            engine: weak,
        })
    }

    #[test]
    fn cancellation_reserves_the_slot_until_proof_cleanup() {
        assert!(travel().reserve());
        assert!(matches!(cancel_pending(), Some(Pending::Travel(_))));
        assert!(!travel().reserve());
        // The old SDK task takes the slot after cleanup, discarding its grant.
        assert!(matches!(take_pending(), Some(Pending::Cancelled)));
        assert!(travel().reserve());
        drop(take_pending());
    }

    #[test]
    fn shutdown_discards_travel_and_a_late_completion_cannot_reopen_the_slot() {
        assert!(travel().reserve());
        close_pending();
        assert!(cancel_pending().is_none());
        assert!(take_pending().is_none());
        assert!(!travel().reserve());
    }
}
