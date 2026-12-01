//! Native callers supply the local account/session; the SDK owns the proof flow.
use std::net::SocketAddr;

pub async fn issue_admission(backend: &str, target: SocketAddr, claimed: &str, session: String) -> Option<String> {
    let result = server_browser_client_sdk::playfab::issue_admission(backend, target, claimed, &session).await?;
    if !result.cleanup_verified {
        swarn!("PlayFab join-proof cleanup could not be confirmed; a public commitment may remain");
    }
    sinfo!(
        "PlayFab account-control proof completed: grant={} cleanup_verified={}",
        result.ticket.is_some(),
        result.cleanup_verified
    );
    result.ticket
}
