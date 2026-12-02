//! Acquire fresh admission at the shared browser/direct-IP travel boundary.
use crate::unchained::{
    features::{server_browser::join_request::JoinRequest, tokio_runtime::TOKIO_RUNTIME},
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::hook_globals::{cli_args, globals},
};
use std::{cell::RefCell, net::SocketAddr};
use unchained_sdk::Chivalry2::{
    Engine::{
        AController, APlayerController, FString, FWeakObjectPtr, GUObjectArray, UEngine, UGameplayStatics, UObjectBase,
        UWorld,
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
            return unsafe { acquire_admission(engine, world, &request, travel_type) };
        }
    }
    super::travel::invalidate_world();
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
    Travel(PreparedTravel, u32),
    Native(JoinTicketDelegate),
    // The SDK still needs to finish cleaning up this account's proof.
    Cancelled,
}

thread_local! {
    static PENDING: RefCell<Pending> = const { RefCell::new(Pending::Idle) };
}

pub(super) unsafe fn local_account() -> Option<String> {
    let world = globals().world()?;
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    unsafe { controller_account(controller) }
}

unsafe fn controller_account(controller: *mut APlayerController) -> Option<String> {
    let controller = unsafe { controller.cast::<AController>().as_ref() }?;
    let state = unsafe { controller.player_state.cast::<ATBLPlayerState>().as_ref() }?;
    let account = unsafe { state.playfab_oss_unique_id.to_native_string() }?;
    JoinRequest::valid_account(&account).then(|| account.to_ascii_uppercase())
}

pub(super) struct AdmissionProof {
    target: SocketAddr,
    account: String,
    backend: String,
    credential: String,
}

pub(super) struct GrantedAdmission {
    target: SocketAddr,
    account: String,
    pub(super) ticket: String,
}

impl AdmissionProof {
    pub(super) unsafe fn start_native(self, delegate: JoinTicketDelegate, create_request: impl FnOnce() -> bool) {
        if self.reserve(Pending::Native(delegate)) {
            if create_request() {
                sinfo!("Native join-ticket acquisition replaced with SDK account-control proof");
                self.spawn();
            } else {
                PENDING.take();
            }
        }
    }

    fn reserve(&self, completion: Pending) -> bool {
        PENDING.with_borrow_mut(|slot| {
            if !matches!(slot, Pending::Idle) {
                swarn!("Admission acquisition already pending");
                return false;
            }
            *slot = completion;
            true
        })
    }

    fn spawn(self) {
        drop(TOKIO_RUNTIME.spawn(async move {
            let grant = self.issue().await;
            run_on_game_thread(move || match PENDING.take() {
                Pending::Travel(travel, kind) => {
                    if let Err(error) = unsafe { travel.resume(grant, kind) } {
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

    pub(super) async fn issue(self) -> Option<GrantedAdmission> {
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
    controller: FWeakObjectPtr,
    engine: FWeakObjectPtr,
    world: FWeakObjectPtr,
}

impl PreparedTravel {
    unsafe fn resume(self, grant: Option<GrantedAdmission>, travel_type: u32) -> Result<(), &'static str> {
        let grant = grant.ok_or("Game identity verification failed")?;
        let array = unsafe { &*GUObjectArray.read() };
        unsafe { self.controller.get_live(array) }.ok_or("Local controller is no longer live")?;
        let world = unsafe { self.world.get_live(array) }.ok_or("Travel world is no longer live")?;
        let engine = unsafe { self.engine.get_live(array) }.ok_or("Engine is no longer live")?;
        if globals()
            .world()
            .map(|world| world.cast::<UObjectBase>() as *const UObjectBase)
            != Some(world as *const UObjectBase)
        {
            return Err("Travel world is no longer current");
        }
        let url = unsafe { JoinRequest::signed(grant.target, &grant.account, &grant.ticket) }
            .and_then(|request| unsafe { request.to_url() })
            .ok_or("Unable to construct validated travel URL")?;
        sinfo!("Resuming validated client travel");
        super::travel::invalidate_world();
        // Resume the same endpoint through its original trampoline.
        unsafe {
            (engine as *const UObjectBase as *mut UEngine).SetClientTravel(
                world as *const UObjectBase as *mut UWorld,
                url.as_ptr(),
                travel_type,
            );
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
            controller,
            engine,
            world,
        },
        unsafe { AdmissionProof::new(target, claimed) }?,
    ))
}

/// Suspend browser travel, never the engine thread. Credentials remain client-local.
unsafe fn acquire_admission(engine: *mut UEngine, world: *mut UWorld, request: &JoinRequest, travel_type: u32) {
    let (travel, proof) = match unsafe { prepare_travel(engine, world, request) } {
        Ok(travel) => travel,
        Err(error) => {
            swarn!("Aborting: {error}");
            return;
        }
    };
    if proof.reserve(Pending::Travel(travel, travel_type)) {
        proof.spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_controller_has_no_local_account() {
        assert_eq!(unsafe { controller_account(std::ptr::null_mut()) }, None);
    }
}
