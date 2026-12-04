//! Complete SDK admission on the game thread for direct travel or a native join.
use super::super::url::TravelUrl;
use crate::unchained::{
    features::auth::{AdmissionProof, controller_account},
    features::tokio_runtime::TOKIO_RUNTIME,
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread, tools::hook_globals::globals,
};
use std::{cell::RefCell, net::SocketAddr};
use unchained_sdk::Chivalry2::{
    Engine::{ETravelType, FWeakObjectPtr, GUObjectArray, UEngine, UGameplayStatics, UObjectBase, UWorld},
    Plugins::OnlineSubsystemPlayFab::OnlineSessionInterfacePlayFab::SessionJoinDelegate,
};

pub(super) fn cancel_pending_admission() {
    unchained_sdk::macros::require_game_thread!();
    if let Some(Continuation::Native(delegate)) = PendingAdmission::with_current(PendingAdmission::cancel) {
        unsafe { delegate.complete(None) };
    }
}

pub(crate) fn shutdown() {
    unchained_sdk::macros::require_game_thread!();
    PendingAdmission::with_current(PendingAdmission::close);
}

/// A second remote join must not cancel the join whose proof owns this slot.
pub(super) fn can_start() -> bool {
    unchained_sdk::macros::require_game_thread!(false);
    PendingAdmission::with_current(|pending| pending.can_start())
}

enum AdmissionState<T> {
    Idle,
    Waiting(T),
    CleaningUp,
    Closed,
}

enum Continuation {
    Travel(PreparedTravel),
    Native(SessionJoinDelegate),
}

struct PendingAdmission<T> {
    state: RefCell<AdmissionState<T>>,
}

impl<T> PendingAdmission<T> {
    const fn new() -> Self {
        Self { state: RefCell::new(AdmissionState::Idle) }
    }

    fn reserve(&self, continuation: T) -> bool {
        if !self.can_start() {
            return false;
        }
        self.state.replace(AdmissionState::Waiting(continuation));
        true
    }

    fn can_start(&self) -> bool {
        match *self.state.borrow() {
            AdmissionState::Idle => true,
            AdmissionState::Closed => false,
            _ => {
                swarn!("A join is already in progress or cleaning up. Wait for it to finish, then try again.");
                false
            }
        }
    }

    // The worker still has to clean up the proof even though we cancelled the join.
    fn cancel(&self) -> Option<T> {
        let mut state = self.state.borrow_mut();
        match &mut *state {
            waiting @ AdmissionState::Waiting(_) => {
                let AdmissionState::Waiting(continuation) = std::mem::replace(waiting, AdmissionState::CleaningUp)
                else { unreachable!() };
                Some(continuation)
            }
            _ => None,
        }
    }

    fn finish(&self) -> Option<T> {
        let mut state = self.state.borrow_mut();
        if matches!(*state, AdmissionState::Closed) {
            return None;
        }
        match std::mem::replace(&mut *state, AdmissionState::Idle) {
            AdmissionState::Waiting(continuation) => Some(continuation),
            _ => None,
        }
    }

    fn close(&self) {
        // Drop the delegate before Unreal teardown, without invoking its callback.
        drop(self.state.replace(AdmissionState::Closed));
    }
}

impl PendingAdmission<Continuation> {
    fn with_current<T>(f: impl FnOnce(&Self) -> T) -> T {
        // Callers guard the game thread; the native delegate is not Send.
        thread_local! {
            static PENDING: PendingAdmission<Continuation> = const { PendingAdmission::new() };
        }
        PENDING.with(f)
    }
}

/// # Safety
/// The delegate must be owned by the game thread and dropped there.
pub(super) unsafe fn start_native(
    proof: AdmissionProof,
    delegate: SessionJoinDelegate,
    create_request: impl FnOnce() -> bool,
) {
    unchained_sdk::macros::require_game_thread!();
    if !PendingAdmission::with_current(|pending| pending.reserve(Continuation::Native(delegate))) {
        return;
    }
    if !create_request() {
        // Native request creation failed; no worker will release this slot.
        drop(PendingAdmission::with_current(PendingAdmission::finish));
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
    match PendingAdmission::with_current(PendingAdmission::finish) {
        Some(Continuation::Travel(travel)) => {
            let Some(ticket) = ticket else { return };
            if let Err(error) = unsafe { travel.resume(ticket) } {
                swarn!("Aborting: {error}");
            }
        }
        Some(Continuation::Native(delegate)) => {
            strace!("Completing native join-ticket acquisition: granted={}", ticket.is_some());
            unsafe { delegate.complete(ticket) };
        }
        None => {}
    }
}

struct PreparedTravel {
    target: SocketAddr,
    account: String,
    explicit: Option<TravelUrl>,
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
        let url = match self.explicit {
            Some(explicit) => unsafe { explicit.with_admission(self.target, &self.account, ticket) },
            None => restart_url(self.target, &self.account, ticket)
                .map(|s| unchained_sdk::Chivalry2::Engine::FString::from(s.as_str())),
        }.ok_or("Unable to construct validated travel URL")?;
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

// Browse discards the supplied URL on restart. Carry no options from either URL.
fn restart_url(target: SocketAddr, account: &str, ticket: &str) -> Option<String> {
    use crate::unchained::features::{auth::valid_account, server_browser::limits::JOIN_OPTIONS_CONTENT_LIMIT};
    if !valid_account(account) || !server_browser_client_sdk::playfab::admission_ticket(ticket) {
        return None;
    }
    let url = format!("{target}?PlayFabId={}?UnofficialTicket={ticket}", account.to_ascii_uppercase());
    (url.len() <= JOIN_OPTIONS_CONTENT_LIMIT).then_some(url)
}

unsafe fn prepare_travel(
    engine: *mut UEngine,
    world: *mut UWorld,
    target: SocketAddr,
    request: Option<TravelUrl>,
) -> Result<(PreparedTravel, AdmissionProof), &'static str> {
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    let claimed = match request.as_ref().map(|url| unsafe { url.playfab_id() })
        .transpose().map_err(|_| "Invalid PlayFab account")?.flatten() {
        Some(account) => account.to_ascii_uppercase(),
        None => unsafe { controller_account(controller) }.ok_or("Local PlayFab account unavailable")?,
    };
    let controller =
        FWeakObjectPtr::new(unsafe { controller.cast::<UObjectBase>().as_ref() }.ok_or("Missing local controller")?);
    let engine = FWeakObjectPtr::new(unsafe { engine.cast::<UObjectBase>().as_ref() }.ok_or("Missing engine")?);
    let world = FWeakObjectPtr::new(unsafe { world.cast::<UObjectBase>().as_ref() }.ok_or("Missing world")?);
    let proof = AdmissionProof::new(target, &claimed);
    Ok((
        PreparedTravel {
            target,
            account: claimed,
            explicit: request,
            controller,
            engine,
            world,
        },
        proof,
    ))
}

/// Suspend browser travel, never the engine thread. Credentials remain client-local.
pub(super) unsafe fn acquire_admission(
    engine: *mut UEngine,
    world: *mut UWorld,
    target: SocketAddr,
    request: Option<TravelUrl>,
) {
    unchained_sdk::macros::require_game_thread!();
    let (travel, proof) = match unsafe { prepare_travel(engine, world, target, request) } {
        Ok(travel) => travel,
        Err(error) => {
            swarn!("Aborting: {error}");
            return;
        }
    };
    if PendingAdmission::with_current(|pending| pending.reserve(Continuation::Travel(travel))) {
        spawn_proof(proof);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_url_contains_only_the_selected_endpoint_and_new_admission() {
        let target = "[::1]:7778".parse().unwrap();
        assert_eq!(restart_url(target, "abc", "a.b.c").as_deref(),
            Some("[::1]:7778?PlayFabId=ABC?UnofficialTicket=a.b.c"));
        assert!(restart_url(target, "abc", "bad?Password=private").is_none());
    }

    #[test]
    fn a_second_join_leaves_the_waiting_continuation_in_place() {
        let pending = PendingAdmission::new();
        assert!(pending.reserve("first"));
        assert!(!pending.can_start());
        assert!(!pending.reserve("second"));
        assert_eq!(pending.finish(), Some("first"));
        assert!(pending.can_start());
    }

    #[test]
    fn cancellation_reserves_the_slot_until_proof_cleanup() {
        let pending = PendingAdmission::new();
        assert!(pending.reserve("first"));
        assert_eq!(pending.cancel(), Some("first"));
        assert!(pending.cancel().is_none());
        assert!(!pending.reserve("second"));
        // The old SDK task takes the slot after cleanup, discarding its grant.
        assert!(pending.finish().is_none());
        assert!(pending.reserve("second"));
        assert_eq!(pending.finish(), Some("second"));
        assert!(pending.finish().is_none());
    }

    #[test]
    fn shutdown_discards_travel_and_a_late_completion_cannot_reopen_the_slot() {
        let pending = PendingAdmission::new();
        assert!(pending.reserve("first"));
        pending.close();
        assert!(pending.cancel().is_none());
        assert!(pending.finish().is_none());
        assert!(!pending.reserve("second"));
    }
}
