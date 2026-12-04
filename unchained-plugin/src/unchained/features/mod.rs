mod mod_metadata;
pub use mod_metadata::Mod;

pub mod rcon;
#[cfg(feature = "server_registration")]
pub(crate) mod auth;
pub(crate) mod server_browser;
#[expect(dead_code, reason = "Shared-store startup and native command dispatch are not wired yet.")]
pub(crate) mod ban_lists;
#[cfg(feature="mod_management")]
#[macro_use]
pub mod mod_management;
pub mod events;
pub mod motd;
pub mod tokio_runtime;
pub mod cooked_header;
pub mod map_markers;
pub mod mod_asset_registry;
pub mod mod_maps;
#[cfg(feature="discord_integration")]
pub mod discord;
pub use discord::DiscordConfig;
pub use discord::initialize_discord_system;
pub mod native_chat;

pub mod config_overrides;
