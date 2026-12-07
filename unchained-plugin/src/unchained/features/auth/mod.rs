//! PlayFab ticket acquisition and host admission policy.
pub(crate) mod client;
pub(crate) mod identity;
pub(crate) mod keys;
mod playfab;
pub(crate) mod server;

pub(crate) use playfab::Playfab;

pub(crate) use crate::unchained::tools::playfab_id::valid_account_id_string;
