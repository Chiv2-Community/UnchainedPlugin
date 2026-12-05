//! Server initialization and hosting compatibility.

pub mod desync;
pub mod graceful_shutdown;
pub mod playable_listen;
pub mod server_init;
#[cfg(feature = "server_registration")]
mod admin_bans;
#[cfg(feature = "server_registration")]
pub(crate) mod permissions;
pub(crate) mod bans;
