//! Signed browser joins and connection-bound native identity authority.
//! All native reads, ID construction and completion execute on the game thread.
use super::eos_identity;
use crate::unchained::{
    features::{
        server_browser::{join_protocol as protocol, playfab_proof},
        tokio_runtime::TOKIO_RUNTIME,
    },
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::hook_globals::{cli_args, globals},
};
use admission_sdk::models::{game_platform_identity::Provider, GameAdmissionClaims};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    sync::atomic::{AtomicU64, Ordering},
};
use unchained_sdk::Chivalry2::{
    Engine::{
        AActor, AController, APlayerController, EObjectFlags, FGuid, FString, FWeakObjectPtr, GUObjectArray,
        UObjectBase,
    },
    Plugins::OnlineSubsystemPlayFab::IdentityInterop::{NativeBoolDelegate, OnlineSharedPtr, PlayFabJoinInterop},
    TBL::{ATBLGameMode, ATBLPlayerController, ATBLPlayerState},
};

#[unchained_macros_core::bind_func_detour(ATBLGameMode::InitializePlayerIdentity, || cli_args().validated_player_identity)]
unsafe fn initialize_identity_detour(mode: *mut ATBLGameMode, controller: *const AController) {
    if controller.is_null() {
        return unsafe { mode.InitializePlayerIdentity(controller) };
    }
    let state = unsafe { (*controller).player_state.cast::<ATBLPlayerState>() };
    if state.is_null() {
        return unsafe { mode.InitializePlayerIdentity(controller) };
    }
    let connection = unsafe { connection_for(state) };
    if connection.is_null() {
        return unsafe { mode.InitializePlayerIdentity(controller) };
    }
    let array = unsafe { &*GUObjectArray.read() };
    let already_verified = VERIFIED_CONNECTIONS.with(|known| {
        let mut known = known.borrow_mut();
        known.retain(|_, weak| unsafe { weak.get(array) }.is_some_and(|object| array.is_live(object)));
        known
            .get(&connection)
            .is_some_and(|weak| unsafe { weak.get(array) }.is_some_and(|object| std::ptr::eq(object, connection)))
    });
    if already_verified {
        return unsafe { mode.InitializePlayerIdentity(controller) };
    }
    // Inactive PlayerStates may contain a cached PlayFab proof; force fresh
    // native confirmation for this new network connection, including reconnects.
    unsafe {
        std::ptr::addr_of_mut!((*state).playfab_oss_unique_id).SetUniqueNetId(&OnlineSharedPtr::default());
    }
    let witness = ConnectionWitness {
        connection: FWeakObjectPtr::new(unsafe { &*connection }),
        address: connection,
        state: FWeakObjectPtr::new(unsafe { &*state.cast::<UObjectBase>() }),
    };
    let previous = INITIALIZING.with(|current| {
        current.replace(Some(AdmissionContext {
            witness,
            started: false,
        }))
    });
    unsafe {
        mode.InitializePlayerIdentity(controller);
    }
    let started = INITIALIZING
        .with(|current| current.replace(previous))
        .is_some_and(|context| context.started);
    if !started && unsafe { witness.current() } {
        // Empty native unique ID takes its explicit rejection path; do not leave
        // a connection admitted if no supported completion branch was entered.
        let empty = FString::new();
        unsafe {
            (state as *const ATBLPlayerState).ConfirmUnofficialJoin(&empty, &empty, &empty);
        }
    }
}

#[unchained_macros_core::bind_func_detour(PlayFabJoinInterop::ConfirmJoin, || cli_args().validated_player_identity)]
unsafe fn confirm_identity_detour(
    _context: *mut c_void,
    playfab: *const FString,
    _unique: *const FString,
    ticket: *const FString,
    callback: *const NativeBoolDelegate,
) -> bool {
    let Some(delegate) = (unsafe { NativeBoolDelegate::clone_from(callback) }) else {
        return false;
    };
    let witness = INITIALIZING.with(|current| {
        let mut context = current.get()?;
        context.started = true;
        current.set(Some(context));
        Some(context.witness)
    });
    let mut completion = AdmissionCompletion { delegate, witness };
    let raw = unsafe { ticket.as_ref() }
        .filter(|value| value.len() <= protocol::OPTIONS_BUDGET + 1)
        .and_then(|value| value.copy_to_string().ok())
        .unwrap_or_default();
    let claims = protocol::admission_ticket(&raw)
        .then(|| ())
        .and_then(|_| {
            let registration = globals().registration.lock().ok()?;
            registration.as_ref()?.consume_admission(&raw).ok()
        })
        .filter(|claims| {
            unsafe { playfab.as_ref() }
                .and_then(|value| value.copy_to_string().ok())
                .is_some_and(|claimed| claimed == claims.sub)
        });
    let ids = claims
        .as_ref()
        .and_then(|claims| unsafe { VerifiedIds::prepare(claims) });
    let ready = match (completion.witness, ids.as_ref()) {
        (Some(witness), Some(ids)) if unsafe { witness.current() } => {
            let array = unsafe { &*GUObjectArray.read() };
            if let Some(state) = unsafe { witness.state.get(array) } {
                unsafe {
                    ids.assign(state as *const UObjectBase as *mut ATBLPlayerState);
                }
                unsafe { witness.current() }
            } else {
                false
            }
        }
        _ => false,
    };
    let applied = unsafe { completion.complete(ready) };
    sinfo!("Offline game join validation completed: accepted={}", applied);
    true
}

// Target the RPC's server implementation, not its wrapper or replication.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSetPlatformOSSUniqueId_Implementation)]
unsafe fn protect_platform_identity_detour(
    controller: *mut ATBLPlayerController,
    id: *const unchained_sdk::Chivalry2::Engine::FUniqueNetIdRepl,
) {
    if cli_args().validated_player_identity && cli_args().is_server() {
        return;
    }
    unsafe {
        controller.ServerSetPlatformOSSUniqueId_Implementation(id);
    }
}

pub fn host_hooks_available() -> bool {
    [
        "initialize_identity_detour",
        "confirm_identity_detour",
        "protect_platform_identity_detour",
        "suppress_provider_token_rpc",
    ]
    .into_iter()
    .all(unchained_macros_core::detour_is_attached)
}

// Block before native RPC routing. A server-side filter would already have
// received the reusable EOS identity proof and would not protect client privacy.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSubmitIdToken, || cli_args().validated_player_identity)]
unsafe fn suppress_provider_token_rpc(_controller: *mut ATBLPlayerController, _token: *const FString) {
    sdebug!("Suppressed native EOS identity-token RPC for validated admission");
}

static TRAVEL_EPOCH: AtomicU64 = AtomicU64::new(0);
static CLIENT_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// Suspend browser travel, never the engine thread. Native credentials remain
/// client-local; only the account-control challenge and identity JWT go backend.
pub unsafe fn intercept_travel(
    controller: *mut APlayerController,
    url: *const FString,
    travel_type: u8,
    seamless: bool,
    guid: *const FGuid,
) -> bool {
    let epoch = TRAVEL_EPOCH.fetch_add(1, Ordering::Relaxed) + 1;
    if !cli_args().validated_player_identity {
        return false;
    }
    let Some(raw) = (unsafe { url.as_ref() })
        .filter(|value| value.len() <= protocol::OPTIONS_BUDGET + 1)
        .and_then(|value| value.copy_to_string().ok())
    else {
        return true;
    };
    let has_account = raw.split('?').skip(1).any(|part| {
        part.split('=')
            .next()
            .is_some_and(|key| key.eq_ignore_ascii_case("PlayFabId"))
    });
    if !has_account {
        // Let local map travel proceed, but never send unsigned IP-targeted
        // browser travel options when validation is enabled.
        return raw.split('?').next().is_some_and(|s| s.parse::<std::net::SocketAddr>().is_ok());
    }
    let Some(target) = protocol::target(&raw) else {
        return true;
    };
    let Some(claimed) = protocol::claimed_account(&raw).map(str::to_owned) else {
        return true;
    };
    let Some(backend) = protocol::trusted_backend(&cli_args().server_browser_backend) else {
        swarn!("Game identity trust configuration rejected; browser travel cancelled");
        return true;
    };
    let Ok(permit) = CLIENT_SLOT.try_acquire() else {
        swarn!("Game identity request already pending; browser travel cancelled");
        return true;
    };
    let Some(object) = (unsafe { controller.cast::<UObjectBase>().as_ref() }) else {
        return true;
    };
    if guid.is_null() {
        return true;
    }
    let guid = unsafe { guid.cast::<[u8; 16]>().read() };
    let weak = FWeakObjectPtr::new(object);
    let Some(credential) =
        (unsafe { OnlineSharedPtr::identity("PlayFab") }).and_then(|identity| unsafe { identity.auth_token() })
    else {
        swarn!("Native game credential unavailable; browser travel cancelled");
        return true;
    };
    let Some(eos_id_token) = (unsafe { eos_identity::copy_local_id_token() }) else {
        swarn!("EOS Connect identity token unavailable; browser travel cancelled");
        return true;
    };
    let world = globals()
        .world()
        .map(|world| FWeakObjectPtr::new(unsafe { &*world.cast::<UObjectBase>() }));
    drop(TOKIO_RUNTIME.spawn(async move {
        let ticket = playfab_proof::issue_admission(&backend, target, &claimed, credential, eos_id_token).await;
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
                let Some(object) = weak.get(array) else {
                    return;
                };
                if !array.is_live(object)
                    || object
                        .object_flags
                        .intersects(EObjectFlags::RF_BeginDestroyed | EObjectFlags::RF_FinishDestroyed)
                {
                    return;
                }
                if world.is_some_and(|old| {
                    old.get(array).is_none_or(|object| {
                        !array.is_live(object)
                            || globals()
                                .world()
                                .map(|world| world.cast::<UObjectBase>() as *const UObjectBase)
                                != Some(object as *const UObjectBase)
                    })
                }) {
                    return;
                }
                let Some(url) = protocol::replace_ticket(&raw, &ticket) else {
                    swarn!("Validated browser travel exceeds the URL budget; cancelled");
                    return;
                };
                let mut url = FString::from(url.as_str());
                let mut guid = guid;
                sinfo!("Resuming validated browser travel");
                globals().set_world(std::ptr::null_mut());
                // Binding calls bypass the travel detour; no second issuance.
                (object as *const UObjectBase as *mut APlayerController).ClientTravelInternal(
                    &mut url,
                    travel_type,
                    seamless,
                    guid.as_mut_ptr().cast(),
                );
            }
        });
    }));
    true
}

#[derive(Clone, Copy)]
struct ConnectionWitness {
    connection: FWeakObjectPtr,
    address: *const UObjectBase,
    state: FWeakObjectPtr,
}
#[derive(Clone, Copy)]
struct AdmissionContext {
    witness: ConnectionWitness,
    started: bool,
}
unsafe fn connection_for(state: *const ATBLPlayerState) -> *const UObjectBase {
    unsafe { state.cast::<AActor>().GetNetConnection().cast() }
}
impl ConnectionWitness {
    unsafe fn current(self) -> bool {
        let array = unsafe { &*GUObjectArray.read() };
        let Some(connection) = (unsafe { self.connection.get(array) }) else {
            return false;
        };
        let Some(state) = (unsafe { self.state.get(array) }) else {
            return false;
        };
        array.is_live(connection)
            && array.is_live(state)
            && std::ptr::eq(connection, self.address)
            && unsafe { connection_for((state as *const UObjectBase).cast()) } == self.address
    }
}
thread_local! {
    static INITIALIZING: Cell<Option<AdmissionContext>>=const {Cell::new(None)};
    static VERIFIED_CONNECTIONS: RefCell<HashMap<*const UObjectBase,FWeakObjectPtr>>=RefCell::new(HashMap::new());
}
struct AdmissionCompletion {
    delegate: NativeBoolDelegate,
    witness: Option<ConnectionWitness>,
}
impl AdmissionCompletion {
    unsafe fn complete(&mut self, mut accepted: bool) -> bool {
        if self.witness.is_some_and(|witness| unsafe { !witness.current() }) {
            return false;
        }
        let array = unsafe { &*GUObjectArray.read() };
        VERIFIED_CONNECTIONS.with(|known| {
            let mut known = known.borrow_mut();
            known.retain(|_, weak| unsafe { weak.get(array) }.is_some_and(|object| array.is_live(object)));
            if known.len() >= 1024 {
                accepted = false;
            }
        });
        let applied = unsafe { self.delegate.complete(accepted) };
        if accepted && applied {
            if let Some(witness) = self.witness {
                VERIFIED_CONNECTIONS.with(|known| known.borrow_mut().insert(witness.address, witness.connection));
            }
        }
        accepted && applied
    }
}
struct VerifiedIds {
    base: OnlineSharedPtr,
    playfab: OnlineSharedPtr,
    platform: OnlineSharedPtr,
}
impl VerifiedIds {
    unsafe fn prepare(claims: &GameAdmissionClaims) -> Option<Self> {
        let ids = &claims.identities;
        let provider = match ids.platform.provider {
            Provider::Steam => "Steam",
            Provider::Eos => "RedpointEOS",
        };
        Some(Self {
            base: unsafe { OnlineSharedPtr::create_id("RedpointEOS", &ids.eos_product_user_id) }?,
            playfab: unsafe { OnlineSharedPtr::create_id("PlayFab", &ids.playfab) }?,
            platform: unsafe { OnlineSharedPtr::create_id(provider, &ids.platform.id) }?,
        })
    }
    unsafe fn assign(&self, state: *mut ATBLPlayerState) {
        unsafe {
            state
                .cast::<unchained_sdk::Chivalry2::Engine::APlayerState>()
                .SetUniqueId(&self.base);
            state.SetPlayFabOSSUniqueId(&self.playfab);
            state.SetPlatformOSSUniqueId(&self.platform);
        }
    }
}
