//! PlayFab ticket acquisition, native URL transport and host admission.
mod client;
pub(crate) mod continuation;
pub(crate) mod host;
pub(crate) mod identity;
mod playfab;
mod request;
mod session;

pub(crate) use client::{AdmissionProof, local_account};
pub(crate) use playfab::PLAYFAB_SUBSYSTEM;
pub(crate) use request::JoinRequest;
pub(crate) use session::matches_native_session;
