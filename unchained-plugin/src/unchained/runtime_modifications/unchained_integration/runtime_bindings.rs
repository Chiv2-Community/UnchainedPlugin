#[cfg(feature = "server_registration")]
use crate::unchained::{
    features::{administration::command_permissions::CommandPermissions, auth::Playfab},
    tools::hook_globals::cli_args,
};
use crate::STARTUP;
use unchained_sdk::Chivalry2::Engine::Runtime::Launch::LaunchEngineLoop::FEngineLoop;

#[unchained_macros_core::bind_func_detour(FEngineLoop::Init)]
unsafe fn engine_loop_init_detour(engine: *mut FEngineLoop) -> i32 {
    let Some(callback) = STARTUP.callback.lock().expect("engine init callback").take() else {
        return unsafe { engine.Init() };
    };

    // Init loads the first frontend map. Its hook needs the Asset Registry bindings.
    let bound = unsafe { callback.run() };
    match &bound {
        Ok(()) => sinfo!("Runtime native bindings initialized."),
        Err(error) => serror!("Runtime binding initialization failed: {error}"),
    }

    let result = unsafe { engine.Init() };
    let ready = result == 0 && bound.is_ok();
    #[cfg(feature = "server_registration")]
    if ready {
        if let Err(error) = unsafe { CommandPermissions::initialize() } {
            serror!("Admin command permissions unavailable: {error}");
        }
        if !cli_args().no_validate_players {
            unsafe { Playfab::initialize() };
        }
    }
    STARTUP.record_native_result(ready);
    result
}
