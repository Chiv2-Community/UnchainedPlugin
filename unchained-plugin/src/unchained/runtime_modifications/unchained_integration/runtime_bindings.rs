//! Complete SDK initialization on the game thread after engine startup.
#[cfg(feature = "server_registration")]
use crate::unchained::features::administration::command_permissions::CommandPermissions;
use unchained_sdk::Chivalry2::Engine::Runtime::Launch::LaunchEngineLoop::FEngineLoop;

#[unchained_macros_core::bind_func_detour(FEngineLoop::Init)]
unsafe fn engine_loop_init_detour(engine: *mut FEngineLoop) -> i32 {
    let result = unsafe { engine.Init() };
    let callback = crate::STARTUP.callback.lock().expect("post-init callback").take();
    if let Some(callback) = callback {
        if result != 0 {
            crate::STARTUP.record_native_result(false);
            return result;
        }
        let ready = unsafe { callback.run() };
        #[cfg(feature = "server_registration")]
        if ready.is_ok() {
            if let Err(error) = unsafe { CommandPermissions::initialize() } {
                serror!("Admin command permissions unavailable: {error}");
            }
            if !crate::cli_args().no_validate_players {
                unsafe { crate::unchained::features::auth::Playfab::initialize() };
            }
        }
        crate::STARTUP.record_native_result(ready.is_ok());
        match ready {
            Ok(()) => sinfo!("Runtime native bindings initialized."),
            Err(error) => serror!("Post-engine initialization failed: {error}"),
        }
    }
    result
}
