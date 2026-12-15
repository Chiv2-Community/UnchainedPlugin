//! Native console command routing and admin RPC dispatch.
use unchained_sdk::Chivalry2::{Engine::FString, TBL::TBLUtilityLibrary::TBLUtility};

#[cfg(feature = "server_registration")]
pub(crate) mod rpc;

#[unchained_macros_core::bind_func_detour(TBLUtility::ExecuteConsoleCommand)]
pub(crate) unsafe fn execute_console_command_detour(command: *const FString) {
    use crate::unchained::features::console_input::{dispatch_console_line, ConsoleInput};
    let Some(text) = (unsafe { command.as_ref() }) else { return };
    if crate::RuntimeStartup::native_ready() {
        if let Ok(line) = text.copy_to_string() {
            if dispatch_console_line(&line, ConsoleInput::Engine).is_none() {
                return;
            }
        }
    }
    sinfo!("Executing: {}", text);
    unsafe { TBLUtility::ExecuteConsoleCommand(command) }
}
