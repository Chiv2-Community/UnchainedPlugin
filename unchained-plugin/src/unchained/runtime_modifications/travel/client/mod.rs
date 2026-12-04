#[cfg(feature = "server_registration")]
mod admission;
#[cfg(feature = "server_registration")]
mod continuation;
#[cfg(feature = "server_registration")]
mod native_ticket;
mod world;

#[cfg(feature = "server_registration")]
pub(crate) use continuation::shutdown;
