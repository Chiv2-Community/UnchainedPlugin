//! Game-thread access to the default PlayFab online subsystem.
use super::identity::PlayfabIdentity;
use crate::unchained::features::server_browser::limits::HOST_STORAGE_LIMIT;
use std::{ptr::NonNull, sync::Mutex, thread::{self, ThreadId}};
use unchained_sdk::Chivalry2::{
    Engine::{
        FName, FString, ThreadSafeSharedPtr,
        Plugins::Online::OnlineSubsystem::{IOnlineSubsystem, OnlineSubsystemTypes::EOnlineSessionState},
    },
    Plugins::OnlineSubsystemPlayFab::OnlineSubsystemPlayFabTypes::FOnlineSessionInfoPlayFab,
};

pub(crate) static PLAYFAB_SUBSYSTEM: Playfab = Playfab { state: Mutex::new(State::BeforeInit) };

#[derive(Clone, Copy)]
struct CachedSubsystem(NonNull<IOnlineSubsystem>);

// SAFETY: Sharing the pointer storage does not grant native access. Playfab
// only returns the pointer on the game thread recorded at engine init.
unsafe impl Send for CachedSubsystem {}

#[derive(Clone, Copy)]
enum State {
    BeforeInit,
    Active { game_thread: ThreadId, subsystem: Option<CachedSubsystem> },
    ShuttingDown,
}

pub(crate) struct Playfab {
    state: Mutex<State>,
}

pub(super) struct PlayfabSession {
    pub(super) server_address: String,
    pub(super) join_ticket: String,
}

impl Playfab {
    /// # Safety
    /// Call after native bindings initialize, on the game thread.
    pub(crate) unsafe fn initialize(&self) {
        self.initialize_with(|| {
            let name = unsafe { FName::new(&FString::from("PlayFab")) };
            NonNull::new(unsafe { IOnlineSubsystem::Get(&name) }.cast_mut())
        });
    }

    fn initialize_with(&self, lookup: impl FnOnce() -> Option<NonNull<IOnlineSubsystem>>) {
        let mut state = self.state.lock().expect("PlayFab cache");
        if !matches!(*state, State::BeforeInit) {
            return;
        }
        *state = State::Active { game_thread: thread::current().id(), subsystem: None };
        drop(state);

        // Claim the only lookup before calling native code, without holding the lock.
        let found = lookup();
        let mut state = self.state.lock().expect("PlayFab cache");
        if let State::Active { subsystem, .. } = &mut *state {
            *subsystem = found.map(CachedSubsystem);
        }
        drop(state);
        if found.is_none() {
            swarn!("PlayFab subsystem unavailable after engine initialization");
        }
    }

    pub(crate) fn shutdown(&self) {
        let mut state = self.state.lock().expect("PlayFab cache");
        if matches!(*state, State::Active { game_thread, .. } if game_thread != thread::current().id()) {
            drop(state);
            swarn!("PlayFab cache shutdown must run on the game thread");
            return;
        }
        *state = State::ShuttingDown;
    }

    // UE owns this instance. Cache it until PreExit in the shipping runtime, which does not use editor subsystem reloads.
    fn subsystem(&self) -> Option<NonNull<IOnlineSubsystem>> {
        let state = *self.state.lock().expect("PlayFab cache");
        let State::Active { game_thread, subsystem } = state else { return None };
        if game_thread != thread::current().id() {
            swarn!("PlayFab subsystem access must run on the game thread");
            return None;
        }
        subsystem.map(|CachedSubsystem(pointer)| pointer)
    }

    /// # Safety
    /// Call on the game thread; drop the returned interface there.
    pub(crate) unsafe fn get_identity(&self) -> Option<PlayfabIdentity> {
        let subsystem = self.subsystem()?;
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
        let subsystem = self.subsystem()?;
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
        let playfab = Playfab { state: Mutex::new(State::BeforeInit) };
        assert!(unsafe { playfab.get_identity() }.is_none());
        assert!(unsafe { playfab.get_session("GameSession") }.is_none());
        *playfab.state.lock().unwrap() = cached_on_this_thread();
        playfab.shutdown();
        unsafe { playfab.initialize() };
        assert!(unsafe { playfab.get_identity() }.is_none());
        assert!(unsafe { playfab.get_session("GameSession") }.is_none());
    }

    #[test]
    fn only_the_game_thread_can_use_or_clear_the_cached_pointer() {
        let playfab = Playfab { state: Mutex::new(cached_on_this_thread()) };
        thread::scope(|scope| {
            scope.spawn(|| {
                assert!(unsafe { playfab.get_identity() }.is_none());
                assert!(unsafe { playfab.get_session("GameSession") }.is_none());
                playfab.shutdown();
            });
        });
        assert_eq!(playfab.subsystem(), Some(NonNull::dangling()));
    }

    #[test]
    fn subsystem_lookup_runs_once_even_if_unavailable() {
        for result in [Some(NonNull::dangling()), None] {
            let playfab = Playfab { state: Mutex::new(State::BeforeInit) };
            playfab.initialize_with(|| {
                assert!(playfab.subsystem().is_none());
                playfab.initialize_with(|| panic!("reentrant lookup"));
                result
            });
            assert_eq!(playfab.subsystem(), result);
            playfab.initialize_with(|| panic!("duplicate lookup"));
            assert_eq!(playfab.subsystem(), result);
            playfab.shutdown();
            playfab.initialize_with(|| panic!("lookup after shutdown"));
            assert!(playfab.subsystem().is_none());
        }
    }

    fn cached_on_this_thread() -> State {
        State::Active {
            game_thread: thread::current().id(),
            subsystem: Some(CachedSubsystem(NonNull::dangling())),
        }
    }
}
