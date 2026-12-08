//! Detours and instruction patches grouped by plugin purpose.

pub mod backend_hooks;
pub mod blueprint_prints;
#[cfg(feature = "kismet_server_identity_hooks")]
mod blueprint_identity;
pub(crate) mod commands;
pub mod config_overrides;
pub(super) mod console_font;
pub mod custom_loading_screens;
pub mod damage_events;
pub mod diagnostics;
pub mod enable_console_commands;
pub mod frontend_patches;
pub mod hosting;
#[cfg(feature = "loose_assets")]
pub mod loose_assets;
pub mod messages;
mod networking;
pub mod ownership_overrides;
pub mod pak_mount;
pub mod travel;
pub mod unchained_integration;
