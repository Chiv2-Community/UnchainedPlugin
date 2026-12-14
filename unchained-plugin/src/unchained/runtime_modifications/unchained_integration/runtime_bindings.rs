//! Bind reflected methods on the game thread at engine init entry.
use unchained_sdk::Chivalry2::Engine::Runtime::Launch::LaunchEngineLoop::FEngineLoop;

#[unchained_macros_core::bind_func_detour(FEngineLoop::Init)]
unsafe fn engine_loop_init_detour(engine: *mut FEngineLoop) -> i32 {
    // Init loads the first frontend map. Its hook needs the Asset Registry bindings.
    let Some(callback) = crate::RuntimeStartup::take_callback() else {
        return unsafe { engine.Init() };
    };
    let bound = unsafe { callback.run() };
    match &bound {
        Ok(()) => sinfo!("Runtime native bindings initialized."),
        Err(error) => serror!("Runtime binding initialization failed: {error}"),
    }

    let result = unsafe { engine.Init() };
    let ready = result == 0 && bound.is_ok();
    #[cfg(feature = "server_registration")]
    if ready && !crate::unchained::tools::hook_globals::cli_args().no_validate_players {
        unsafe { crate::unchained::features::auth::Playfab::initialize() };
    }
    crate::RuntimeStartup::finish_native_init(ready);
    result
}
