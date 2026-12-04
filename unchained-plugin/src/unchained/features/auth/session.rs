use super::{JoinRequest, playfab_subsystem};
use crate::unchained::features::server_browser::limits::HOST_STORAGE_LIMIT;
use server_browser_client_sdk::playfab::admission_ticket;
use std::net::SocketAddr;
use unchained_sdk::Chivalry2::{
    Engine::Plugins::Online::OnlineSubsystem::OnlineSubsystemTypes::EOnlineSessionState,
    Engine::{FName, FString, ThreadSafeSharedPtr},
    Plugins::OnlineSubsystemPlayFab::OnlineSubsystemPlayFabTypes::FOnlineSessionInfoPlayFab,
};

struct GameSessionTicket {
    server_address: String,
    join_ticket: String,
}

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
        && unsafe { game_session_ticket() }.is_some_and(|session| {
            ticket == session.join_ticket
                && unsafe { JoinRequest::parse(&session.server_address) }.and_then(|url| url.target()) == Some(target)
        })
}

/// # Safety
/// Call on the game thread with PlayFab bindings initialized.
unsafe fn game_session_ticket() -> Option<GameSessionTicket> {
    const TICKET_STORAGE_LIMIT: usize = 32 * 1024 + 1;
    let name = unsafe { FName::new(&FString::from("GameSession")) };
    unsafe {
        let subsystem = playfab_subsystem()?;
        let interface = ThreadSafeSharedPtr::from_native_output(|out| {
            subsystem.as_ptr().GetSessionInterface(out);
        })?;
        let session = interface.Get().GetNamedSession(name).as_ref()?;
        // PlayFab_OnMatchmakeSuccess sets InProgress before broadcasting completion.
        if session.state != EOnlineSessionState::InProgress {
            return None;
        }
        let info = session.info.cast::<FOnlineSessionInfoPlayFab>().as_ref()?;
        Some(GameSessionTicket {
            server_address: info.address.copy_to_string_bounded(HOST_STORAGE_LIMIT).ok()?,
            join_ticket: info.ticket.copy_to_string_bounded(TICKET_STORAGE_LIMIT).ok()?,
        })
    }
}
