use super::playfab_subsystem;
use crate::unchained::features::server_browser::limits::HOST_STORAGE_LIMIT;
use unchained_sdk::Chivalry2::Engine::Plugins::Online::OnlineSubsystem::Interfaces::OnlineSessionInterface::IOnlineSession;
use unchained_sdk::Chivalry2::{
    Engine::Plugins::Online::OnlineSubsystem::OnlineSubsystemTypes::EOnlineSessionState,
    Engine::{FName, FString},
    Plugins::OnlineSubsystemPlayFab::OnlineSubsystemPlayFabTypes::FOnlineSessionInfoPlayFab,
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
        let subsystem = playfab_subsystem()?;
        let mut interface = unchained_sdk::Chivalry2::Engine::ThreadSafeSharedPtr::default();
        subsystem.as_ptr().GetSessionInterface(&mut interface);
        if interface.object.is_null() {
            return None;
        }
        let session = interface
            .object
            .cast::<IOnlineSession>()
            .GetNamedSession(name)
            .as_ref()?;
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
