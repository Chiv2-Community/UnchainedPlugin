//! Networking behavior overrides.

pub mod ipv6_support;
pub mod travel;
#[cfg(feature = "server_registration")]
pub(crate) mod validated_identity;
