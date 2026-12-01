//! Player connections, server initialization, and hosting compatibility.

pub mod connections;
pub mod desync;
pub mod graceful_shutdown;
pub mod playable_listen;
pub mod server_init;
#[cfg(feature = "server_registration")]
pub(crate) mod session_bans;
