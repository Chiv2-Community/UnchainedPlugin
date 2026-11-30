//! Complete SDK initialization on the game thread after engine startup.
use unchained_sdk::Chivalry2::Engine::Runtime::Launch::LaunchEngineLoop::FEngineLoop;

#[unchained_macros_core::bind_func_detour(FEngineLoop::Init)]
unsafe fn engine_loop_init_detour(engine: *mut FEngineLoop) -> i32 {
    let result = unsafe { engine.Init() };
    let callback = crate::POST_ENGINE_INIT.lock().expect("post-init callback").take();
    if let Some(callback) = callback {
        let ready = unsafe { callback.run() };
        let _ = crate::NATIVE_READY.set(ready.is_ok());
        match ready {
            Ok(()) => sinfo!("Runtime native bindings initialized."),
            Err(error) => serror!("Post-engine initialization failed: {error}"),
        }
    }
    result
}
