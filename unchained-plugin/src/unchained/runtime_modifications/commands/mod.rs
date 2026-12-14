//! Native console command routing and admin RPC dispatch.
use unchained_sdk::Chivalry2::{Engine::FString, TBL::TBLUtilityLibrary::TBLUtility};

#[cfg(feature = "server_registration")]
pub(crate) mod rpc;

#[unchained_macros_core::bind_func_detour(TBLUtility::ExecuteConsoleCommand)]
pub(crate) unsafe fn execute_console_command_detour(command: *const FString) {
    sinfo!("Executing: {}", unsafe { &*command });
    unsafe { TBLUtility::ExecuteConsoleCommand(command) }
}
