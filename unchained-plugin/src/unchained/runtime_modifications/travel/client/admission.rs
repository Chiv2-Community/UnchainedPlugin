//! Acquire fresh admission at the shared browser/direct-IP travel boundary.
use crate::unchained::{
    features::{server_browser::join_request::JoinRequest, tokio_runtime::TOKIO_RUNTIME},
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::hook_globals::{cli_args, globals},
};
use std::{cell::RefCell, net::SocketAddr};
use unchained_sdk::Chivalry2::{
    Engine::{
        AController, APlayerController, ETravelType, FString, FWeakObjectPtr, GUObjectArray, UEngine, UGameplayStatics,
        UObjectBase, UObjectType, UWorld,
    },
    Plugins::OnlineSubsystemPlayFab::IdentityInterop::OnlineIdentity,
    Plugins::OnlineSubsystemPlayFab::JoinTicketInterop::JoinTicketDelegate,
    TBL::{ATBLPlayerController, ATBLPlayerState},
};

// Browser travel and native console open meet here, after controller callbacks.
#[unchained_macros_core::bind_func_detour(UEngine::SetClientTravel, || !cli_args().no_validate_players)]
unsafe fn signed_client_travel(engine: *mut UEngine, world: *mut UWorld, url: *const u16, travel_type: u32) {
    cancel_pending_admission();
    if url.is_null() {
        return unsafe { engine.SetClientTravel(world, url, travel_type) };
    }
    match unsafe { JoinRequest::from_travel_url(url) } {
        None => return,
        Some(request) if request.is_local() => {}
        Some(_) if crate::NATIVE_READY.get() != Some(&true) || world.is_null() || travel_type > 2 => return,
        Some(request) if unsafe { super::native_ticket::owns_admission(&request) } => {}
        Some(request) => {
            return unsafe { acquire_admission(engine, world, &request) };
        }
    }
    super::world::invalidate_world();
    unsafe { engine.SetClientTravel(world, url, travel_type) };
}

// Block before native RPC routing; a host filter would already receive the proof.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSubmitIdToken, || !cli_args().no_validate_players)]
unsafe fn suppress_provider_token_rpc(_controller: *mut ATBLPlayerController, _token: *const FString) {
    sdebug!("Suppressed native EOS identity-token RPC for validated admission");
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

thread_local! {
    static PENDING: RefCell<Pending> = const { RefCell::new(Pending::Idle) };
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

pub(super) unsafe fn local_account() -> Option<String> {
    let world = globals().world()?;
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    unsafe { controller_account(controller) }
}

unsafe fn controller_account(controller: *mut APlayerController) -> Option<String> {
    let controller = unsafe { controller.cast::<AController>().as_ref() }?;
    let state = unsafe { ATBLPlayerState::from_ptr(controller.player_state) }?;
    let account = unsafe { state.playfab_oss_unique_id.to_native_string() }?;
    JoinRequest::valid_account(&account).then(|| account.to_ascii_uppercase())
}

pub(super) struct AdmissionProof {
    target: SocketAddr,
    account: String,
    backend: String,
    credential: String,
}

struct GrantedAdmission {
    target: SocketAddr,
    account: String,
    ticket: String,
}

impl AdmissionProof {
    pub(super) unsafe fn start_native(self, delegate: JoinTicketDelegate, create_request: impl FnOnce() -> bool) {
        if !Pending::Native(delegate).reserve() {
            return;
        }
        if !create_request() {
            PENDING.take();
            return;
        }
        sinfo!("Native join-ticket acquisition replaced with SDK account-control proof");
        self.spawn();
    }

    fn spawn(self) {
        drop(TOKIO_RUNTIME.spawn(async move {
            let grant = self.issue().await;
            run_on_game_thread(move || match PENDING.take() {
                Pending::Travel(travel) => {
                    if let Err(error) = unsafe { travel.resume(grant) } {
                        swarn!("Aborting: {error}");
                    }
                }
                Pending::Native(delegate) => {
                    sinfo!("Completing native join-ticket acquisition: granted={}", grant.is_some());
                    unsafe { delegate.complete(grant.as_ref().map(|grant| grant.ticket.as_str())) };
                }
                Pending::Cancelled | Pending::Idle => {}
            });
        }));
    }

    pub(super) unsafe fn new(target: SocketAddr, account: String) -> Result<Self, &'static str> {
        let backend = server_browser_client_sdk::playfab::trusted_backend(&cli_args().server_browser_backend)
            .ok_or("Invalid server-browser backend URL")?;
        let identity = unsafe { OnlineIdentity::get("PlayFab") }.ok_or("PlayFab identity interface unavailable")?;
        let credential = unsafe { identity.auth_token() }.ok_or("PlayFab credential unavailable")?;
        Ok(Self {
            target,
            account,
            backend,
            credential,
        })
    }

    async fn issue(self) -> Option<GrantedAdmission> {
        let result = server_browser_client_sdk::playfab::issue_admission(
            &self.backend,
            self.target,
            &self.account,
            &self.credential,
        )
        .await?;
        if !result.cleanup_verified {
            swarn!("PlayFab join-proof cleanup could not be confirmed; a public commitment may remain");
        }
        sinfo!(
            "PlayFab account-control proof completed: grant={} cleanup_verified={}",
            result.ticket.is_some(),
            result.cleanup_verified
        );
        Some(GrantedAdmission {
            target: self.target,
            account: self.account,
            ticket: result.ticket?,
        })
    }
}

struct PreparedTravel {
    destination_password: Option<String>,
    controller: FWeakObjectPtr,
    engine: FWeakObjectPtr,
    world: FWeakObjectPtr,
}

impl PreparedTravel {
    unsafe fn resume(self, grant: Option<GrantedAdmission>) -> Result<(), &'static str> {
        let grant = grant.ok_or("Game identity verification failed")?;
        let array = unsafe { &*GUObjectArray.read() };
        unsafe { self.controller.get_live(array) }.ok_or("Local controller is no longer live")?;
        let world = unsafe { self.world.get_live_ptr(array) }.ok_or("Travel world is no longer live")?;
        let engine = unsafe { self.engine.get_live_ptr(array) }.ok_or("Engine is no longer live")?;
        if globals().world() != Some(world.cast()) {
            return Err("Travel world is no longer current");
        }
        let url = unsafe {
            JoinRequest::signed(
                grant.target,
                &grant.account,
                &grant.ticket,
                self.destination_password.as_deref(),
            )
        }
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
    Ok((
        PreparedTravel {
            destination_password: unsafe { request.destination_password() }
                .map_err(|_| "Invalid destination password")?,
            controller,
            engine,
            world,
        },
        unsafe { AdmissionProof::new(target, claimed) }?,
    ))
}

/// Suspend browser travel, never the engine thread. Credentials remain client-local.
unsafe fn acquire_admission(engine: *mut UEngine, world: *mut UWorld, request: &JoinRequest) {
    let (travel, proof) = match unsafe { prepare_travel(engine, world, request) } {
        Ok(travel) => travel,
        Err(error) => {
            swarn!("Aborting: {error}");
            return;
        }
    };
    if Pending::Travel(travel).reserve() {
        proof.spawn();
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

    #[test]
    fn missing_controller_has_no_local_account() {
        assert_eq!(unsafe { controller_account(std::ptr::null_mut()) }, None);
    }
}
