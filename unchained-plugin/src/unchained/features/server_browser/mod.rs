#[cfg(feature = "server_registration")]
pub(crate) mod http;
#[cfg(feature = "server_registration")]
pub(crate) mod server_metadata;
pub(crate) mod urls;
#[cfg(feature = "server_registration")]
mod a2s_query;
#[cfg(feature = "server_registration")]
pub(crate) mod registration;
#[cfg(feature = "server_registration")]
pub(crate) mod admission;
#[cfg(feature = "server_registration")]
pub(crate) mod admission_transport;
#[cfg(feature = "server_registration")]
pub(crate) mod join_options;
