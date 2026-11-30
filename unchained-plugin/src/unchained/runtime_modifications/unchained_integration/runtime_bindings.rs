//! Resolve runtime bindings and attach their hooks during game-thread initialization.

use std::sync::{Mutex, OnceLock};
use unchained_macros_core::PatchState;
use unchained_sdk::Chivalry2::Engine::Runtime::Launch::LaunchEngineLoop::FEngineLoop;

#[unchained_macros_core::bind_func_detour(FEngineLoop::Init)]
unsafe fn engine_loop_init_detour(engine: *mut FEngineLoop) -> i32 {
    unsafe { initialize(); }
    let result = unsafe { engine.Init() };
    if crate::NATIVE_READY.get() == Some(&true) {
        if let Err(error) = unsafe { super::super::console_font::install() } { swarn!("Mono scrollback: {error}"); }
    }
    // Retry only unresolved work if some classes were unavailable at entry.
    unsafe { initialize(); }
    if crate::NATIVE_READY.set(false).is_ok() {
        serror!("Native initialization failed; dependent features will not start");
    }
    result
}

#[derive(Default)]
struct State {
    patches: PatchState,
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
        *crate::unchained::startup::BASE_ADDR, platform, &mut crate::NativePatchWriter, &mut state.patches,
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
