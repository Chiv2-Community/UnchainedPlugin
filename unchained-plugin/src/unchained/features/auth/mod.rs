//! PlayFab ticket acquisition, native URL transport and host admission.
mod client;
pub(crate) mod continuation;
mod request;
mod session;

pub(crate) use client::{local_account, AdmissionProof};
pub(crate) use request::{JoinRequest, UPDATE_PLUGIN};
