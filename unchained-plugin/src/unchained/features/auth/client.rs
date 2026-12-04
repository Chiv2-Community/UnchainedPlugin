//! Acquire a signed ticket using the local PlayFab session.
use super::{JoinRequest, PLAYFAB_SUBSYSTEM};
use crate::unchained::tools::hook_globals::{cli_args, globals};
use server_browser_client_sdk::playfab;
use std::net::SocketAddr;
use unchained_sdk::Chivalry2::{
    Engine::{AController, APlayerController, UGameplayStatics, UObjectType},
    TBL::ATBLPlayerState,
};

pub(crate) struct AdmissionProof {
    target: SocketAddr,
    account: String,
    backend: String,
}

impl AdmissionProof {
    pub(crate) fn new(target: SocketAddr, account: &str) -> Result<Self, &'static str> {
        let backend =
            playfab::trusted_backend(&cli_args().server_browser_backend).ok_or("Invalid server-browser backend URL")?;
        Ok(Self {
            target,
            account: account.to_owned(),
            backend,
        })
    }

    pub(crate) async fn request_join_ticket(self) -> Option<String> {
        let mut used_account_proof = false;
        let attempt = playfab::issue_with_session(&self.backend, self.target, &self.account, || async {
            used_account_proof = true;
            let (sender, receiver) = tokio::sync::oneshot::channel();
            crate::unchained::runtime_modifications::unchained_integration::game_thread::run_on_game_thread(
                move || {
                    let token = unsafe {
                        PLAYFAB_SUBSYSTEM.get_identity().and_then(|identity| identity.get_playfab_auth_token())
                    };
                    let _ = sender.send(token);
                },
            );
            receiver.await.ok().flatten()
        })
        .await;
        let ticket = attempt.and_then(|attempt| {
            if !attempt.cleanup_verified {
                swarn!("Could not confirm that temporary verification data was removed from your PlayFab account.");
            }
            attempt.ticket
        });
        if ticket.is_some() {
            if used_account_proof {
                sinfo!("PlayFab ID validated. Join token received.");
            } else {
                sinfo!("Join token received.");
            }
        } else {
            swarn!("Could not get a ticket to join the server. Please try joining again.");
        }
        ticket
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
