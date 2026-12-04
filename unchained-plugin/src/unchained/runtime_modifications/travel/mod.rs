//! Native travel and player admission hooks.

mod client;
mod server;
#[cfg(feature = "server_registration")]
mod url;

#[cfg(feature = "server_registration")]
pub(crate) use client::shutdown;
