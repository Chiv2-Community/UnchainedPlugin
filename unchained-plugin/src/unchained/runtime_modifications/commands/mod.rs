//! Native console command routing and admin RPC dispatch.
use unchained_sdk::Chivalry2::{Engine::FString, TBL::TBLUtilityLibrary::TBLUtility};

#[cfg(feature = "server_registration")]
pub(crate) mod permissions;
#[cfg(feature = "server_registration")]
pub(crate) mod rpc;

#[unchained_macros_core::bind_func_detour(TBLUtility::ExecuteConsoleCommand)]
pub(crate) unsafe fn execute_console_command_detour(command: *const FString) {
    #[cfg(feature = "server_registration")]
    if !crate::cli_args().is_server() {
        if let Some(line) = unsafe { command.as_ref() }.and_then(|s| s.copy_to_string().ok()) {
            if rpc::try_forward_console(&line) {
                return;
            }
        }
    }
    sinfo!("Executing: {}", unsafe { &*command });
    unsafe { TBLUtility::ExecuteConsoleCommand(command) }
}
