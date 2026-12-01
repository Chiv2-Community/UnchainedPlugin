//! Networking behavior overrides.

#[cfg(feature = "server_registration")]
pub(crate) mod client_admission;
pub mod ipv6_support;
#[cfg(feature = "server_registration")]
pub(crate) mod native_ticket;
pub mod travel;
#[cfg(feature = "server_registration")]
pub(crate) mod validated_identity;
