//! Complete SDK admission on the game thread for direct travel or a native join.
use crate::unchained::{
    features::{
        auth::{controller_account, AdmissionProof},
        server_browser::join_request::JoinRequest,
        tokio_runtime::TOKIO_RUNTIME,
    },
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::hook_globals::globals,
};
use std::{cell::RefCell, net::SocketAddr};
use unchained_sdk::Chivalry2::{
    Engine::{ETravelType, FWeakObjectPtr, GUObjectArray, UEngine, UGameplayStatics, UObjectBase, UWorld},
    Plugins::OnlineSubsystemPlayFab::JoinTicketInterop::JoinTicketDelegate,
};

thread_local! {
    static PENDING: RefCell<Pending> = const { RefCell::new(Pending::Idle) };
}

pub(super) fn cancel_pending_admission() {
    let previous = PENDING.with_borrow_mut(|pending| match pending {
        Pending::Idle => Pending::Idle,
        _ => std::mem::replace(pending, Pending::Cancelled),
    });
    if let Pending::Native(delegate) = previous {
        unsafe { delegate.complete(None) };
    }
}

#[derive(Default)]
enum Pending {
    #[default]
    Idle,
    Travel(PreparedTravel),
    Native(JoinTicketDelegate),
    // The SDK still needs to finish cleaning up this account's proof.
    Cancelled,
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

pub(super) unsafe fn start_native(
    proof: AdmissionProof,
    delegate: JoinTicketDelegate,
    create_request: impl FnOnce() -> bool,
) {
    if !Pending::Native(delegate).reserve() {
        return;
    }
    if !create_request() {
        PENDING.take();
        return;
    }
    sinfo!("Native join-ticket acquisition replaced with SDK account-control proof");
    spawn_proof(proof);
}

fn spawn_proof(proof: AdmissionProof) {
    drop(TOKIO_RUNTIME.spawn(async move {
        let ticket = proof.issue().await;
        run_on_game_thread(move || match PENDING.take() {
            Pending::Travel(travel) => {
                if let Err(error) = unsafe { travel.resume(ticket.as_deref()) } {
                    swarn!("Aborting: {error}");
                }
            }
            Pending::Native(delegate) => {
                sinfo!(
                    "Completing native join-ticket acquisition: granted={}",
                    ticket.is_some()
                );
                unsafe { delegate.complete(ticket.as_deref()) };
            }
            Pending::Cancelled | Pending::Idle => {}
        });
    }));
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
    unsafe fn resume(self, ticket: Option<&str>) -> Result<(), &'static str> {
        let ticket = ticket.ok_or("Game identity verification failed")?;
        let array = unsafe { &*GUObjectArray.read() };
        unsafe { self.controller.get_live(array) }.ok_or("Local controller is no longer live")?;
        let world = unsafe { self.world.get_live_ptr(array) }.ok_or("Travel world is no longer live")?;
        let engine = unsafe { self.engine.get_live_ptr(array) }.ok_or("Engine is no longer live")?;
        if globals().world() != Some(world.cast()) {
            return Err("Travel world is no longer current");
        }
        let url =
            unsafe { JoinRequest::signed(self.target, &self.account, ticket, self.destination_password.as_deref()) }
                .and_then(|request| unsafe { request.to_url() })
                .ok_or("Unable to construct validated travel URL")?;
        sinfo!("Resuming validated client travel");
        super::world::invalidate_world();
        // This fresh signed URL must not inherit options from LastURL.
        unsafe {
            engine
                .cast::<UEngine>()
                .SetClientTravel(world.cast(), url.as_ptr(), ETravelType::TRAVEL_Absolute as u32);
        }
        Ok(())
    }
}

unsafe fn prepare_travel(
    engine: *mut UEngine,
    world: *mut UWorld,
    request: &JoinRequest,
) -> Result<(PreparedTravel, AdmissionProof), &'static str> {
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    let target = request.target().ok_or("Invalid join destination")?;
    let claimed = match unsafe { request.playfab_id() }.map_err(|_| "Invalid PlayFab account")? {
        Some(account) => account.to_ascii_uppercase(),
        None => unsafe { controller_account(controller) }.ok_or("Local PlayFab account unavailable")?,
    };
    let controller =
        FWeakObjectPtr::new(unsafe { controller.cast::<UObjectBase>().as_ref() }.ok_or("Missing local controller")?);
    let engine = FWeakObjectPtr::new(unsafe { engine.cast::<UObjectBase>().as_ref() }.ok_or("Missing engine")?);
    let world = FWeakObjectPtr::new(unsafe { world.cast::<UObjectBase>().as_ref() }.ok_or("Missing world")?);
    let proof = unsafe { AdmissionProof::new(target, &claimed) }?;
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
pub(super) unsafe fn acquire_admission(engine: *mut UEngine, world: *mut UWorld, request: &JoinRequest) {
    let (travel, proof) = match unsafe { prepare_travel(engine, world, request) } {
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

    #[test]
    fn rejected_native_join_cancels_travel_until_cleanup() {
        // Inert weak handles (integer fields only); the travel must never resume.
        let travel = || {
            let weak = unsafe { std::mem::zeroed() };
            Pending::Travel(PreparedTravel {
                target: ([127, 0, 0, 1], 7777).into(),
                account: "ABC".into(),
                destination_password: Some("fixture".into()),
                controller: weak,
                world: weak,
                engine: weak,
            })
        };
        assert!(travel().reserve());
        let mut result = [usize::MAX; 2];
        unsafe {
            super::super::native_ticket::get_join_ticket_detour(
                std::ptr::null_mut(),
                result.as_mut_ptr().cast(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
        assert_eq!(result, [0; 2]);
        assert!(!travel().reserve());
        // The old SDK task takes the slot after cleanup, discarding its grant.
        assert!(matches!(PENDING.take(), Pending::Cancelled));
        assert!(travel().reserve());
        PENDING.take();
    }
}
