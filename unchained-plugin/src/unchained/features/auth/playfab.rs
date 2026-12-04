//! Game-thread access to the default PlayFab online subsystem.
use super::identity::PlayfabIdentity;
use crate::unchained::features::server_browser::limits::HOST_STORAGE_LIMIT;
use std::{cell::Cell, ptr::NonNull};
use unchained_sdk::Chivalry2::{
    Engine::{
        FName, FString, ThreadSafeSharedPtr,
        Plugins::Online::OnlineSubsystem::{IOnlineSubsystem, OnlineSubsystemTypes::EOnlineSessionState},
    },
    Plugins::OnlineSubsystemPlayFab::OnlineSubsystemPlayFabTypes::FOnlineSessionInfoPlayFab,
};

thread_local! {
    pub(crate) static PLAYFAB_SUBSYSTEM: Playfab = const { Playfab { subsystem: Cell::new(Subsystem::BeforeInit) } };
}

#[derive(Clone, Copy)]
enum Subsystem {
    BeforeInit,
    Unresolved,
    Ready(NonNull<IOnlineSubsystem>),
    ShuttingDown,
}

pub(crate) struct Playfab {
    subsystem: Cell<Subsystem>,
}

pub(super) struct PlayfabSession {
    pub(super) server_address: String,
    pub(super) join_ticket: String,
}

impl Playfab {
    /// # Safety
    /// Call after native bindings initialize, on the game thread.
    pub(crate) unsafe fn initialize(&self) {
        if matches!(self.subsystem.get(), Subsystem::BeforeInit) {
            self.subsystem.set(Subsystem::Unresolved);
            let _ = unsafe { self.subsystem() };
        }
    }

    pub(crate) fn shutdown(&self) {
        self.subsystem.set(Subsystem::ShuttingDown);
    }

    // UE owns this instance. Cache it until PreExit in the shipping runtime, which does not use editor subsystem reloads.
    unsafe fn subsystem(&self) -> Option<NonNull<IOnlineSubsystem>> {
        match self.subsystem.get() {
            Subsystem::Ready(subsystem) => Some(subsystem),
            Subsystem::Unresolved => {
                // Retry on demand if the subsystem was not available at startup.
                let name = unsafe { FName::new(&FString::from("PlayFab")) };
                let subsystem = NonNull::new(unsafe { IOnlineSubsystem::Get(&name) }.cast_mut())?;
                self.subsystem.set(Subsystem::Ready(subsystem));
                Some(subsystem)
            }
            Subsystem::BeforeInit | Subsystem::ShuttingDown => None,
        }
    }

    /// # Safety
    /// Call on the game thread; drop the returned interface there.
    pub(crate) unsafe fn get_identity(&self) -> Option<PlayfabIdentity> {
        let subsystem = unsafe { self.subsystem() }?;
        let interface = ThreadSafeSharedPtr::from_native_output(|out| unsafe {
            subsystem.as_ptr().GetIdentityInterface(out);
        })?;
        Some(PlayfabIdentity::new(interface))
    }

    /// Copy an active named session without retaining a pointer into the session list.
    /// # Safety
    /// Call on the game thread.
    pub(super) unsafe fn get_session(&self, name: &str) -> Option<PlayfabSession> {
        const TICKET_STORAGE_LIMIT: usize = 32 * 1024 + 1;
        let subsystem = unsafe { self.subsystem() }?;
        let interface = ThreadSafeSharedPtr::from_native_output(|out| unsafe {
            subsystem.as_ptr().GetSessionInterface(out);
        })?;
        let name = unsafe { FName::new(&FString::from(name)) };
        let session = unsafe { interface.Get().GetNamedSession(name).as_ref() }?;
        // PlayFab marks the session InProgress before broadcasting join completion.
        if session.state != EOnlineSessionState::InProgress {
            return None;
        }
        let info = unsafe { session.info.cast::<FOnlineSessionInfoPlayFab>().as_ref() }?;
        Some(PlayfabSession {
            server_address: info.address.copy_to_string_bounded(HOST_STORAGE_LIMIT).ok()?,
            join_ticket: info.ticket.copy_to_string_bounded(TICKET_STORAGE_LIMIT).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups_do_not_call_native_code_before_init_or_after_shutdown() {
        let playfab = Playfab { subsystem: Cell::new(Subsystem::BeforeInit) };
        assert!(unsafe { playfab.get_identity() }.is_none());
        assert!(unsafe { playfab.get_session("GameSession") }.is_none());
        playfab.subsystem.set(Subsystem::Ready(NonNull::dangling()));
        playfab.shutdown();
        unsafe { playfab.initialize() };
        assert!(unsafe { playfab.get_identity() }.is_none());
        assert!(unsafe { playfab.get_session("GameSession") }.is_none());
    }
}
