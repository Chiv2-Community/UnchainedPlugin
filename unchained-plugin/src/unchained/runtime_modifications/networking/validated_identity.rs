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
        AActor, AController, APlayerController, APlayerState, FGuid, FString, FWeakObjectPtr, GUObjectArray, UEngine,
        UGameplayStatics, UObjectBase, UWorld,
    },
    Plugins::OnlineSubsystemPlayFab::IdentityInterop::{
        NativeBoolDelegate, OnlineIdentity, OnlineSharedPtr, PlayFabJoinInterop,
    },
    TBL::{ATBLGameMode, ATBLPlayerController, ATBLPlayerState},
};

// Native console open reaches SetClientTravel without the controller RPC wrapper.
#[unchained_macros_core::bind_func_detour(UEngine::SetClientTravel, || !cli_args().no_validate_players)]
unsafe fn signed_direct_travel(engine: *mut UEngine, world: *mut UWorld, url: *const u16, travel_type: u32) {
    if TRAVEL_BYPASS.with(Cell::get) || url.is_null() {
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
    let url = FString::from(raw.as_str());
    let guid = [0u8; 16];
    unsafe {
        intercept_travel(controller, &url, travel_type as u8, false, guid.as_ptr().cast());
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
            mode: FWeakObjectPtr::new(unsafe { &*mode.cast::<UObjectBase>() }),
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
        })
        .filter(|claims| INITIALIZING.with(|current| {
            let Some(context) = current.get() else { return false; };
            let array = unsafe { &*GUObjectArray.read() };
            let Some(mode) = (unsafe { context.mode.get(array) }).filter(|mode| array.is_live(*mode)) else { return false; };
            unsafe { crate::unchained::runtime_modifications::hosting::session_bans::is_banned(
                (mode as *const UObjectBase).cast(), &claims.sub,
            ) == Some(false) }
        }));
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
        "signed_direct_travel",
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

/// Suspend browser travel, never the engine thread. Native credentials remain
/// client-local; only the account-control challenge goes to the backend.
pub unsafe fn intercept_travel(
    controller: *mut APlayerController,
    url: *const FString,
    travel_type: u8,
    seamless: bool,
    guid: *const FGuid,
) -> bool {
    let epoch = TRAVEL_EPOCH.fetch_add(1, Ordering::Relaxed) + 1;
    if cli_args().no_validate_players {
        return false;
    }
    let Some(raw) =
        (unsafe { url.as_ref() }).and_then(|value| value.copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT).ok())
    else {
        return true;
    };
    let Some(parsed) = (unsafe { protocol::destination(&raw) }) else {
        return true;
    };
    if parsed.valid == 0 {
        return true;
    }
    let options = raw.find('?').map_or("", |index| &raw[index..]);
    let account_key = FString::from("PlayFabId");
    let (target, claimed) = if !unsafe { UGameplayStatics::has_option(FString::from(options), &account_key) } {
        if parsed.host.is_empty()
            || parsed
                .host
                .copy_to_string_bounded(HOST_STORAGE_LIMIT)
                .ok()
                .is_some_and(|host| host.is_empty())
        {
            return false;
        }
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
            return true;
        };
        let Some(target) = protocol::target(&parsed) else {
            return true;
        };
        (target, account.to_ascii_uppercase())
    } else {
        let Some(target) = protocol::target(&parsed) else {
            return true;
        };
        let Some(account) = (unsafe { UGameplayStatics::parse_option(FString::from(options), &account_key) })
            .copy_to_string_bounded(PLAYFAB_ID_STORAGE_LIMIT)
            .ok()
            .filter(|account| join_options::account(account).is_some())
        else {
            return true;
        };
        (target, account.to_ascii_uppercase())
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
        (unsafe { OnlineIdentity::get("PlayFab") }).and_then(|identity| unsafe { identity.auth_token() })
    else {
        swarn!("Native game credential unavailable; browser travel cancelled");
        return true;
    };
    let world = globals()
        .world()
        .map(|world| FWeakObjectPtr::new(unsafe { &*world.cast::<UObjectBase>() }));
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
                let Some(object) = weak.get_live(array) else {
                    return;
                };
                if world.is_some_and(|old| {
                    old.get_live(array).is_none_or(|object| {
                        globals()
                            .world()
                            .map(|world| world.cast::<UObjectBase>() as *const UObjectBase)
                            != Some(object as *const UObjectBase)
                    })
                }) {
                    return;
                }
                let Some(url) = protocol::signed_travel(target, &claimed, &ticket) else {
                    swarn!("Validated browser travel exceeds the URL budget; cancelled");
                    return;
                };
                let mut url = FString::from(url.as_str());
                let mut guid = guid;
                sinfo!("Resuming validated client travel");
                globals().set_world(std::ptr::null_mut());
                // Binding calls bypass the travel detour; no second issuance.
                let _bypass = TravelBypass::enter();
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
    mode: FWeakObjectPtr,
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
    static TRAVEL_BYPASS: Cell<bool> = const { Cell::new(false) };
    static INITIALIZING: Cell<Option<AdmissionContext>>=const {Cell::new(None)};
    static VERIFIED_CONNECTIONS: RefCell<HashMap<*const UObjectBase,FWeakObjectPtr>>=RefCell::new(HashMap::new());
}
struct TravelBypass(bool);
impl TravelBypass {
    fn enter() -> Self {
        Self(TRAVEL_BYPASS.with(|flag| flag.replace(true)))
    }
}
impl Drop for TravelBypass {
    fn drop(&mut self) {
        TRAVEL_BYPASS.with(|flag| flag.set(self.0));
    }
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
