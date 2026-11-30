//! Resolve runtime bindings and attach their hooks during game-thread initialization.

use std::sync::{Mutex, OnceLock};
use unchained_sdk::Chivalry2::Engine::Runtime::Launch::LaunchEngineLoop::FEngineLoop;

#[unchained_macros_core::bind_func_detour(FEngineLoop::Init)]
unsafe fn engine_loop_init_detour(engine: *mut FEngineLoop) -> i32 {
    unsafe { initialize(); }
    let result = unsafe { engine.Init() };
    unsafe { initialize(); }
    if crate::NATIVE_READY.get() == Some(&true) {
        for (name, result) in unsafe { crate::PATCHES.lock().expect("patch state").finish_engine_init(&mut crate::NativePatchWriter) } {
            match result { Ok(()) => sinfo!("Patch applied: {name}"), Err(error) => swarn!("Patch {name}: {error}") }
        }
    }
    if crate::NATIVE_READY.set(false).is_ok() {
        serror!("Native initialization failed; dependent features will not start");
    }
    result
}

#[derive(Default)]
struct State {
    last_error: Option<String>,
}

/// # Safety
/// Invoke on the game thread at startup while native callers are quiescent.
pub(super) unsafe fn initialize() {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    let Ok(mut state) = STATE.get_or_init(Default::default).try_lock() else { return };
    if crate::NATIVE_READY.get().is_some() { return; }
    let platform = unchained_sdk::current_platform();
    let result = unsafe { unchained_sdk::blueprints::initialize(
        *crate::unchained::startup::BASE_ADDR, platform, &mut crate::NativePatchWriter, &mut crate::PATCHES.lock().expect("patch state"),
    ) };
    match result {
        Ok(()) => {
            let _ = crate::NATIVE_READY.set(true);
            sinfo!("Runtime native bindings initialized.");
        }
        Err(error) => {
            if state.last_error.as_ref() != Some(&error) {
                swarn!("Runtime native initialization pending: {}", error);
                state.last_error = Some(error);
            }
        }
    }
}
