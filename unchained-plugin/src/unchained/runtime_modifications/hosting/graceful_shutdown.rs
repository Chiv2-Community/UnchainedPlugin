//! Release admission state and unregister the server before engine shutdown.

use unchained_sdk::Chivalry2::TBL::TBLEngine::UTBLEngine;

#[unchained_macros_core::bind_func_detour(UTBLEngine::PreExit)]
pub(crate) unsafe fn pre_exit_detour(this: *mut UTBLEngine) {
    crate::unchained::features::administration::bans::shutdown();
    #[cfg(feature = "server_registration")]
    shutdown_admission();
    unsafe { this.PreExit() };
}

#[cfg(feature = "server_registration")]
fn shutdown_admission() {
    crate::unchained::features::administration::permissions::shutdown();
    crate::unchained::features::auth::keys::shutdown();
    crate::unchained::runtime_modifications::travel::shutdown();
    crate::unchained::features::auth::Playfab::shutdown();
    let result = std::panic::catch_unwind(|| {
        crate::unchained::features::tokio_runtime::TOKIO_RUNTIME
            .block_on(crate::unchained::features::server_browser::registration::shutdown());
    });
    if result.is_err() {
        swarn!("Server-browser shutdown failed; continuing engine teardown");
    }
}
