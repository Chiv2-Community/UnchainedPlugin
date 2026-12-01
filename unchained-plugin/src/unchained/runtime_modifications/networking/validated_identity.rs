//! Signed client joins and connection-bound native identity authority.
//! All native reads, ID construction and completion execute on the game thread.
use crate::unchained::features::server_browser::limits::*;
use crate::unchained::{
    features::{
        server_browser::{join_options, join_protocol as protocol, playfab_proof},
        tokio_runtime::TOKIO_RUNTIME,
    },
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::hook_globals::{cli_args, globals},
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    sync::atomic::{AtomicU64, Ordering},
};
use unchained_sdk::Chivalry2::{
    Engine::{
        AActor, AController, APlayerController, APlayerState, FString, FWeakObjectPtr, GUObjectArray, UEngine,
        UGameplayStatics, UObjectBase, UWorld, FURL,
    },
    Plugins::OnlineSubsystemPlayFab::IdentityInterop::{
        NativeBoolDelegate, OnlineIdentity, OnlineSharedPtr, PlayFabJoinInterop,
    },
    TBL::{ATBLGameMode, ATBLPlayerController, ATBLPlayerState},
};

// Browser travel and native console open meet here, after controller callbacks.
#[unchained_macros_core::bind_func_detour(UEngine::SetClientTravel, || !cli_args().no_validate_players)]
unsafe fn signed_client_travel(engine: *mut UEngine, world: *mut UWorld, url: *const u16, travel_type: u32) {
    let epoch = TRAVEL_EPOCH.fetch_add(1, Ordering::Relaxed) + 1;
    if url.is_null() {
        return unsafe { engine.SetClientTravel(world, url, travel_type) };
    }
    let Ok(raw) = (unsafe { FString::copy_utf16_z_bounded(url, JOIN_OPTIONS_CONTENT_LIMIT) }) else {
        return;
    };
    let Some(parsed) = (unsafe { protocol::destination(&raw) }) else {
        return;
    };
    if parsed.valid == 0 {
        return;
    }
    if parsed
        .host
        .copy_to_string_bounded(HOST_STORAGE_LIMIT)
        .ok()
        .is_some_and(|host| host.is_empty())
        || parsed.host.is_empty()
    {
        super::travel::invalidate_world();
        return unsafe { engine.SetClientTravel(world, url, travel_type) };
    }
    // FURL uses preinit native bindings; only remote identity work requires the
    // later reflected-hook stage. Preserve local travel during engine startup.
    if crate::NATIVE_READY.get() != Some(&true) || world.is_null() || travel_type > 2 {
        return;
    }
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    if controller.is_null() {
        swarn!("Direct join requires a logged-in local player; travel cancelled");
        return;
    }
    unsafe {
        acquire_admission(engine, world, controller, &raw, &parsed, travel_type, epoch);
    }
}

#[unchained_macros_core::bind_func_detour(ATBLGameMode::InitializePlayerIdentity, || !cli_args().no_validate_players)]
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
        known.retain(|_, weak| unsafe { weak.get_live(array) }.is_some());
        known
            .get(&connection)
            .is_some_and(|weak| unsafe { weak.get_live(array) }.is_some_and(|object| std::ptr::eq(object, connection)))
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

#[unchained_macros_core::bind_func_detour(PlayFabJoinInterop::ConfirmJoin, || !cli_args().no_validate_players)]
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
        .and_then(|value| value.copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT).ok())
        .unwrap_or_default();
    let claims = protocol::admission_ticket(&raw)
        .then(|| ())
        .and_then(|_| {
            let registration = globals().registration.lock().ok()?;
            registration.as_ref()?.consume_admission(&raw).ok()
        })
        .filter(|claims| {
            unsafe { playfab.as_ref() }
                .and_then(|value| value.copy_to_string_bounded(PLAYFAB_ID_STORAGE_LIMIT).ok())
                .is_some_and(|claimed| claimed == claims.sub)
        });
    let ids = claims
        .as_ref()
        .and_then(|claims| unsafe { OnlineIdentity::get("PlayFab")?.create_player_id(&claims.sub) });
    let ready = match (completion.witness, ids.as_ref()) {
        (Some(witness), Some(ids)) if unsafe { witness.current() } => {
            let array = unsafe { &*GUObjectArray.read() };
            if let Some(state) = unsafe { witness.state.get_live(array) } {
                unsafe {
                    (state as *const UObjectBase as *mut ATBLPlayerState).SetPlayFabOSSUniqueId(ids.as_shared_ptr());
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
    if !cli_args().no_validate_players && cli_args().is_server() {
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
        "freeze_network_identity",
        "freeze_playfab_identity",
        "freeze_platform_identity",
        "signed_client_travel",
    ]
    .into_iter()
    .all(unchained_macros_core::detour_is_attached)
}

// Client replication callbacks run in a different process with no verified
// connection entries. Freeze host identities only after verified completion.
#[unchained_macros_core::bind_func_detour(APlayerState::SetUniqueId, || !cli_args().no_validate_players)]
unsafe fn freeze_network_identity(state: *mut APlayerState, id: *const OnlineSharedPtr) {
    if unsafe { identity_is_frozen(state.cast()) } {
        return;
    }
    unsafe {
        state.SetUniqueId(id);
    }
}

#[unchained_macros_core::bind_func_detour(ATBLPlayerState::SetPlayFabOSSUniqueId, || !cli_args().no_validate_players)]
unsafe fn freeze_playfab_identity(state: *mut ATBLPlayerState, id: *const OnlineSharedPtr) {
    if unsafe { identity_is_frozen(state) } {
        return;
    }
    unsafe {
        state.SetPlayFabOSSUniqueId(id);
    }
}

#[unchained_macros_core::bind_func_detour(ATBLPlayerState::SetPlatformOSSUniqueId, || !cli_args().no_validate_players)]
unsafe fn freeze_platform_identity(state: *mut ATBLPlayerState, id: *const OnlineSharedPtr) {
    if unsafe { identity_is_frozen(state) } {
        return;
    }
    unsafe {
        state.SetPlatformOSSUniqueId(id);
    }
}

// Block before native RPC routing. A server-side filter would already have
// received the reusable EOS identity proof and would not protect client privacy.
#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerSubmitIdToken, || !cli_args().no_validate_players)]
unsafe fn suppress_provider_token_rpc(_controller: *mut ATBLPlayerController, _token: *const FString) {
    sdebug!("Suppressed native EOS identity-token RPC for validated admission");
}

static TRAVEL_EPOCH: AtomicU64 = AtomicU64::new(0);
static CLIENT_SLOT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub(super) fn cancel_pending_admission() {
    TRAVEL_EPOCH.fetch_add(1, Ordering::Relaxed);
}

/// Suspend browser travel, never the engine thread. Native credentials remain
/// client-local; only the account-control challenge goes to the backend.
unsafe fn acquire_admission(
    engine: *mut UEngine,
    world: *mut UWorld,
    controller: *mut APlayerController,
    raw: &str,
    parsed: &FURL,
    travel_type: u32,
    epoch: u64,
) {
    let Some(target) = protocol::target(parsed) else {
        return;
    };
    let options = raw.find('?').map_or("", |index| &raw[index..]);
    let account_key = FString::from("PlayFabId");
    let claimed = if !unsafe { UGameplayStatics::has_option(FString::from(options), &account_key) } {
        let state = unsafe {
            (*controller.cast::<AController>())
                .player_state
                .cast::<ATBLPlayerState>()
                .as_ref()
        };
        let account = state.and_then(|state| unsafe { state.playfab_oss_unique_id.to_native_string() });
        let Some(account) = account.filter(|id| {
            !id.is_empty() && id.len() <= PLAYFAB_ID_CONTENT_LIMIT && id.bytes().all(|b| b.is_ascii_hexdigit())
        }) else {
            swarn!("Direct join requires a local PlayFab identity; travel cancelled");
            return;
        };
        account.to_ascii_uppercase()
    } else {
        let Some(account) = (unsafe { UGameplayStatics::parse_option(FString::from(options), &account_key) })
            .copy_to_string_bounded(PLAYFAB_ID_STORAGE_LIMIT)
            .ok()
            .filter(|account| join_options::account(account).is_some())
        else {
            return;
        };
        account.to_ascii_uppercase()
    };
    let Some(backend) = protocol::trusted_backend(&cli_args().server_browser_backend) else {
        swarn!("Game identity trust configuration rejected; browser travel cancelled");
        return;
    };
    let Ok(permit) = CLIENT_SLOT.try_acquire() else {
        swarn!("Game identity request already pending; browser travel cancelled");
        return;
    };
    let Some(object) = (unsafe { controller.cast::<UObjectBase>().as_ref() }) else {
        return;
    };
    let weak = FWeakObjectPtr::new(object);
    let engine = FWeakObjectPtr::new(unsafe { &*engine.cast::<UObjectBase>() });
    let world = FWeakObjectPtr::new(unsafe { &*world.cast::<UObjectBase>() });
    let Some(credential) =
        (unsafe { OnlineIdentity::get("PlayFab") }).and_then(|identity| unsafe { identity.auth_token() })
    else {
        swarn!("Native game credential unavailable; browser travel cancelled");
        return;
    };
    drop(TOKIO_RUNTIME.spawn(async move {
        let ticket = playfab_proof::issue_admission(&backend, target, &claimed, credential).await;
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
                if weak.get_live(array).is_none() {
                    return;
                }
                let Some(world) = world.get_live(array) else {
                    return;
                };
                let Some(engine) = engine.get_live(array) else {
                    return;
                };
                if globals()
                    .world()
                    .map(|world| world.cast::<UObjectBase>() as *const UObjectBase)
                    != Some(world as *const UObjectBase)
                {
                    return;
                }
                let Some(url) = protocol::signed_travel(target, &claimed, &ticket) else {
                    swarn!("Validated browser travel exceeds the URL budget; cancelled");
                    return;
                };
                let url = FString::from(url.as_str());
                sinfo!("Resuming validated client travel");
                super::travel::invalidate_world();
                // Resume the same endpoint through its original trampoline.
                (engine as *const UObjectBase as *mut UEngine).SetClientTravel(
                    world as *const UObjectBase as *mut UWorld,
                    url.as_ptr(),
                    travel_type,
                );
            }
        });
    }));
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
unsafe fn identity_is_frozen(state: *const ATBLPlayerState) -> bool {
    if state.is_null() {
        return false;
    }
    let connection = unsafe { connection_for(state) };
    if connection.is_null() {
        return false;
    }
    let array = unsafe { &*GUObjectArray.read() };
    VERIFIED_CONNECTIONS.with(|known| {
        known
            .borrow()
            .get(&connection)
            .is_some_and(|weak| unsafe { weak.get_live(array) }.is_some_and(|object| std::ptr::eq(object, connection)))
    })
}
impl ConnectionWitness {
    unsafe fn current(self) -> bool {
        let array = unsafe { &*GUObjectArray.read() };
        let Some(connection) = (unsafe { self.connection.get_live(array) }) else {
            return false;
        };
        let Some(state) = (unsafe { self.state.get_live(array) }) else {
            return false;
        };
        std::ptr::eq(connection, self.address)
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
            known.retain(|_, weak| unsafe { weak.get_live(array) }.is_some());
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
