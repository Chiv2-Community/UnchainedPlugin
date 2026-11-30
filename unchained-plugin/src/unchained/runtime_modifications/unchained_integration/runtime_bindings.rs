//! Resolve runtime bindings and attach their hooks during game-thread initialization.

use std::sync::{Mutex, OnceLock};
use unchained_macros_core::{PatchPhase, PatchState, WindowsPatchWriter};
use unchained_macros_patternsleuth::PatternsleuthResolver;
use unchained_sdk::{PlatformType, Chivalry2::Engine::Runtime::Launch::LaunchEngineLoop::FEngineLoop};

#[unchained_macros_core::bind_func_detour(FEngineLoop::Init)]
unsafe fn engine_loop_init_detour(engine: *mut FEngineLoop) -> i32 {
    unsafe { enter_phase(PatchPhase::PreEngineInit); }
    let result = unsafe { engine.Init() };
    unsafe { enter_phase(PatchPhase::PostEngineInit); }
    if crate::NATIVE_READY.set(false).is_ok() {
        serror!("Native initialization failed; dependent features will not start");
    }
    result
}

unsafe fn enter_phase(phase: PatchPhase) {
    static PATCHES: OnceLock<Mutex<PatchState>> = OnceLock::new();
    let mut patches = PATCHES.get_or_init(Default::default).lock().expect("runtime patch state");
    let platform = unchained_sdk::current_platform();
    let result = (|| -> Result<(),String> {
        unsafe { unchained_sdk::blueprints::initialize(
            *crate::unchained::startup::BASE_ADDR, platform, phase, crate::NATIVE_READY.get() == Some(&true),
            &mut WindowsPatchWriter, &mut patches,
        )?; }
        if crate::NATIVE_READY.set(true).is_ok() {
            sinfo!("Runtime native bindings initialized.");
        }
        if phase == PatchPhase::PostEngineInit {
            let scan = crate::unchained::startup::SCAN_CONTEXT.get().ok_or("missing native scan context")?;
            unsafe { crate::apply_patches::<PatternsleuthResolver<PlatformType>>(scan, platform, phase, &mut WindowsPatchWriter, &mut patches)?; }
        }
        Ok(())
    })();
    if let Err(error) = result { swarn!("{phase:?} runtime initialization: {error}"); }
}
