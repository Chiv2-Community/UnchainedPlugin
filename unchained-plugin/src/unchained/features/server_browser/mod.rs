#[cfg(feature = "server_registration")]
mod a2s_query;
#[cfg(feature = "server_registration")]
pub(crate) mod http;
pub(crate) mod limits;
#[cfg(feature = "server_registration")]
pub(crate) mod registration;
#[cfg(feature = "server_registration")]
pub(crate) mod server_metadata;
pub(crate) mod urls;

#[cfg(feature = "server_registration")]
pub(crate) const AUTH_UNAVAILABLE: &str = "Server-side authentication failure. Contact the server admin. You aren't banned, but the server is unable to validate your account.";
