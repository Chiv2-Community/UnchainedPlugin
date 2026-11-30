//! Resolve runtime bindings and attach their hooks during game-thread initialization.

use std::sync::LazyLock;
use unchained_macros_core::{PatchPhase, PatchState, WindowsPatchWriter};
use unchained_macros_patternsleuth::PatternsleuthResolver;
use unchained_sdk::blueprints::BlueprintInitialization;
use unchained_sdk::{Chivalry2::Engine::Runtime::Launch::LaunchEngineLoop::FEngineLoop, PlatformType};

#[unchained_macros_core::bind_func_detour(FEngineLoop::Init)]
unsafe fn engine_loop_init_detour(engine: *mut FEngineLoop) -> i32 {
    static STATE: LazyLock<std::sync::Mutex<(BlueprintInitialization, PatchState)>> = LazyLock::new(Default::default);
    let base = *crate::unchained::startup::BASE_ADDR;
    let platform = unchained_sdk::current_platform();
    let pre = unsafe {
        STATE
            .lock()
            .expect("runtime state")
            .0
            .pre_engine_initialize(base, platform, &mut WindowsPatchWriter)
    };
    publish_readiness(pre);
    let result = unsafe { engine.Init() };
    let mut state = STATE.lock().expect("runtime state");
    let post = unsafe { state.0.post_engine_initialize(base, platform, &mut WindowsPatchWriter) };
    if publish_readiness(post) {
        let patches = crate::unchained::startup::SCAN_CONTEXT
            .get()
            .ok_or_else(|| "missing native scan context".to_string())
            .and_then(|scan| unsafe {
                crate::apply_patches::<PatternsleuthResolver<PlatformType>>(
                    scan,
                    platform,
                    PatchPhase::PostEngineInit,
                    &mut WindowsPatchWriter,
                    &mut state.1,
                )
            });
        if let Err(error) = patches {
            swarn!("Post-engine patches: {error}");
        }
    }
    if crate::NATIVE_READY.set(false).is_ok() {
        serror!("Native initialization failed; dependent features will not start");
    }
    result
}

fn publish_readiness(result: Result<(), String>) -> bool {
    let ready = result.is_ok();
    match result {
        Ok(()) if crate::NATIVE_READY.set(true).is_ok() => sinfo!("Runtime native bindings initialized."),
        Err(error) => swarn!("Runtime initialization: {error}"),
        _ => (),
    }
    ready
}
