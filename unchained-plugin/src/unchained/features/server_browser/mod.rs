#[cfg(feature = "server_registration")]
mod a2s_query;
#[cfg(feature = "server_registration")]
pub(crate) mod http;
#[cfg(feature = "server_registration")]
pub(crate) mod join_options;
#[cfg(feature = "server_registration")]
pub(crate) mod join_protocol;
pub(crate) mod limits;
#[cfg(feature = "server_registration")]
pub(crate) mod playfab_proof;
#[cfg(feature = "server_registration")]
pub(crate) mod registration;
#[cfg(feature = "server_registration")]
pub(crate) mod server_metadata;
pub(crate) mod urls;
