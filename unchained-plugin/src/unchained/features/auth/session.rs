use crate::unchained::features::server_browser::limits::HOST_STORAGE_LIMIT;
use unchained_sdk::Chivalry2::{
    Engine::{FName, FString},
    Engine::Plugins::Online::OnlineSubsystem::OnlineSubsystemTypes::EOnlineSessionState,
    Plugins::OnlineSubsystemPlayFab::{
        OnlineSessionInterfacePlayFab::with_named_session, OnlineSubsystemPlayFabTypes::FOnlineSessionInfoPlayFab,
    },
};

pub(super) struct GameSessionTicket {
    pub server_address: String,
    pub join_ticket: String,
}

/// # Safety
/// Call on the game thread with PlayFab bindings initialized.
pub(super) unsafe fn game_session_ticket() -> Option<GameSessionTicket> {
    const TICKET_STORAGE_LIMIT: usize = 32 * 1024 + 1;
    let name = unsafe { FName::new(&FString::from("GameSession")) };
    unsafe {
        with_named_session(name, |session| {
            // PlayFab_OnMatchmakeSuccess sets InProgress before broadcasting completion.
            if session.state != EOnlineSessionState::InProgress {
                return None;
            }
            let info = session.info.cast::<FOnlineSessionInfoPlayFab>().as_ref()?;
            Some(GameSessionTicket {
                server_address: info.address.copy_to_string_bounded(HOST_STORAGE_LIMIT).ok()?,
                join_ticket: info.ticket.copy_to_string_bounded(TICKET_STORAGE_LIMIT).ok()?,
            })
        })
    }
}
