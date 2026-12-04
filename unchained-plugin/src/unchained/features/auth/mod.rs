//! PlayFab ticket acquisition, native URL transport and host admission.
mod client;
pub(crate) mod continuation;
pub(crate) mod host;
pub(crate) mod identity;
mod request;
mod session;

pub(crate) use client::{AdmissionProof, local_account};
pub(crate) use request::JoinRequest;
pub(crate) use session::matches_native_session;

use unchained_sdk::Chivalry2::Engine::{FName, FString, Plugins::Online::OnlineSubsystem::IOnlineSubsystem};

unsafe fn playfab_subsystem() -> Option<std::ptr::NonNull<IOnlineSubsystem>> {
    let name = unsafe { FName::new(&FString::from("PlayFab")) };
    std::ptr::NonNull::new(unsafe { IOnlineSubsystem::Get(&name) }.cast_mut())
}
