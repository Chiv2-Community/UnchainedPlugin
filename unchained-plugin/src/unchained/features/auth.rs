//! Client-local inputs for the browser SDK's PlayFab account-control flow.
use crate::unchained::{
    features::server_browser::join_request::JoinRequest,
    tools::hook_globals::{cli_args, globals},
};
use server_browser_client_sdk::playfab;
use std::net::SocketAddr;
use unchained_sdk::Chivalry2::Plugins::OnlineSubsystemPlayFab::IdentityInterop::OnlineIdentity;
use unchained_sdk::Chivalry2::{
    Engine::{AController, APlayerController, UGameplayStatics, UObjectType},
    TBL::ATBLPlayerState,
};

pub(crate) struct AdmissionProof {
    target: SocketAddr,
    account: String,
    backend: String,
    credential: String,
}

impl AdmissionProof {
    /// # Safety
    /// Read the local PlayFab identity on the game thread with native bindings initialized.
    pub(crate) unsafe fn new(target: SocketAddr, account: &str) -> Result<Self, &'static str> {
        let backend =
            playfab::trusted_backend(&cli_args().server_browser_backend).ok_or("Invalid server-browser backend URL")?;
        let identity = unsafe { OnlineIdentity::get("PlayFab") }.ok_or("PlayFab identity interface unavailable")?;
        let credential = unsafe { identity.auth_token() }.ok_or("PlayFab credential unavailable")?;
        Ok(Self {
            target,
            account: account.to_owned(),
            backend,
            credential,
        })
    }

    pub(crate) async fn issue(self) -> Option<String> {
        let attempt = playfab::issue_admission(&self.backend, self.target, &self.account, &self.credential).await?;
        if !attempt.cleanup_verified {
            swarn!("PlayFab join-proof cleanup could not be confirmed; a public commitment may remain");
        }
        sinfo!(
            "PlayFab account-control proof completed: grant={} cleanup_verified={}",
            attempt.ticket.is_some(),
            attempt.cleanup_verified
        );
        attempt.ticket
    }
}

pub(crate) unsafe fn local_account() -> Option<String> {
    let world = globals().world()?;
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    unsafe { controller_account(controller) }
}

pub(crate) unsafe fn controller_account(controller: *mut APlayerController) -> Option<String> {
    let controller = unsafe { controller.cast::<AController>().as_ref() }?;
    let state = unsafe { ATBLPlayerState::from_ptr(controller.player_state) }?;
    let account = unsafe { state.playfab_oss_unique_id.to_native_string() }?;
    JoinRequest::valid_account(&account).then(|| account.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_controller_has_no_local_account() {
        assert_eq!(unsafe { controller_account(std::ptr::null_mut()) }, None);
    }
}
