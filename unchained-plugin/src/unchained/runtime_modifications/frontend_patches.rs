//! Frontend startup options, mod asset initialization, and startup messages.

use unchained_sdk::Chivalry2::TBL::TBLGameInstance::*;
use crate::unchained::tools::hook_globals::cli_args;
use std::sync::atomic::{AtomicBool, Ordering};
use unchained_macros_core::{register_patch, Patch};

struct FrontendStartup {
    initialized: AtomicBool,
}

impl FrontendStartup {
    fn claim_first_load() -> bool {
        static STARTUP: FrontendStartup = FrontendStartup { initialized: AtomicBool::new(false) };
        !STARTUP.initialized.swap(true, Ordering::SeqCst)
    }
}

// Startup anti-cheat-message patch in UTBLGameInstance::Init.
#[register_patch(EACAntiCheatMesssage)]
static SUPPRESS_ANTI_CHEAT_MESSAGE: Patch = Patch::nop(0xE, 5);

#[unchained_macros_core::bind_func_detour(UTBLGameInstance::LoadFrontEndMap)]
pub(crate) unsafe fn load_front_end_map_detour(
    this: *mut UTBLGameInstance,
    _url: *mut unchained_sdk::Chivalry2::Engine::FString,
) -> bool {
    let args = cli_args();
    let password = args
        .server_password
        .as_ref()
        .map(|value| format!("?Password={value}"))
        .unwrap_or_default();
    let rcon = if args.rcon_port.is_some() {
        "?rcon"
    } else {
        ""
    };
    let first_load = FrontendStartup::claim_first_load();
    let startup = if first_load { "?startup" } else { "" };
    if first_load {
        // Mounting precedes frontend loading; registration must not unwind
        // through the native callback.
        let result = std::panic::catch_unwind(|| {
            crate::unchained::features::mod_maps::auto_register_all_assets();
        });
        if result.is_err() {
            serror!("Mod asset registration panicked; continuing without it");
        }
    }
    let map_url = format!("Frontend{password}{rcon}{startup}");
    #[cfg(feature = "verbose_hooks")]
    sinfo!("Loading frontend map");
    let mut map_url = unchained_sdk::Chivalry2::Engine::FString::from(map_url.as_str());
    unsafe { this.LoadFrontEndMap(&mut map_url) }
}
