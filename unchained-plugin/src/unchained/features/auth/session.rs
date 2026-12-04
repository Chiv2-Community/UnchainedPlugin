use super::{JoinRequest, PLAYFAB_SUBSYSTEM};
use server_browser_client_sdk::playfab::admission_ticket;
use std::net::SocketAddr;

/// # Safety
/// Native URL and PlayFab bindings must be initialized; game-thread only.
pub(crate) unsafe fn matches_native_session(request: &JoinRequest, target: SocketAddr) -> bool {
    if request.target() != Some(target) {
        return false;
    }
    let Ok(Some(ticket)) = (unsafe { request.ticket() }) else {
        return false;
    };
    admission_ticket(&ticket)
        && PLAYFAB_SUBSYSTEM.with(|playfab| unsafe {
            playfab.get_session("GameSession").is_some_and(|session| {
                ticket == session.join_ticket
                    && JoinRequest::parse(&session.server_address).and_then(|url| url.target()) == Some(target)
            })
        })
}
