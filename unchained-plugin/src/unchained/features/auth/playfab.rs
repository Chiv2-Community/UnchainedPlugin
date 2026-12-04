//! Game-thread access to the default PlayFab online subsystem.
use super::identity::PlayfabIdentity;
use crate::unchained::features::server_browser::limits::HOST_STORAGE_LIMIT;
use std::{ptr::NonNull, sync::Mutex};
use unchained_sdk::Chivalry2::{
    Engine::{
        FName, FString, ThreadSafeSharedPtr,
        Plugins::Online::OnlineSubsystem::{IOnlineSubsystem, OnlineSubsystemTypes::EOnlineSessionState},
    },
    Plugins::OnlineSubsystemPlayFab::OnlineSubsystemPlayFabTypes::FOnlineSessionInfoPlayFab,
};

#[derive(Clone, Copy)]
struct CachedSubsystem(NonNull<IOnlineSubsystem>);

// SAFETY: The cache only lends this pointer through guarded game-thread access.
unsafe impl Send for CachedSubsystem {}

#[derive(Clone, Copy)]
enum State {
    BeforeInit,
    Active(Option<CachedSubsystem>),
    ShuttingDown,
}

pub(crate) struct Playfab {
    subsystem: NonNull<IOnlineSubsystem>,
}

struct PlayfabCache {
    state: Mutex<State>,
}

impl PlayfabCache {
    const fn new() -> Self {
        Self { state: Mutex::new(State::BeforeInit) }
    }

    fn global() -> &'static Self {
        static CACHE: PlayfabCache = PlayfabCache::new();
        &CACHE
    }

    fn initialize_with(&self, lookup: impl FnOnce() -> Option<NonNull<IOnlineSubsystem>>) {
        let mut state = self.state.lock().expect("PlayFab cache");
        if !matches!(*state, State::BeforeInit) {
            return;
        }
        *state = State::Active(None);
        drop(state);

        // Claim the only lookup before calling native code, without holding the lock.
        let found = lookup();
        let mut state = self.state.lock().expect("PlayFab cache");
        if let State::Active(subsystem) = &mut *state {
            *subsystem = found.map(CachedSubsystem);
        }
        drop(state);
        if found.is_none() {
            swarn!("PlayFab subsystem unavailable after engine initialization");
        }
    }

    // UE owns this instance. Cache it until PreExit in the shipping runtime.
    fn get(&self) -> Option<Playfab> {
        match *self.state.lock().expect("PlayFab cache") {
            State::Active(Some(CachedSubsystem(subsystem))) => Some(Playfab { subsystem }),
            _ => None,
        }
    }

    fn close(&self) {
        *self.state.lock().expect("PlayFab cache") = State::ShuttingDown;
    }
}

pub(super) struct PlayfabSession {
    pub(super) server_address: String,
    pub(super) join_ticket: String,
}

impl Playfab {
    /// # Safety
    /// Call after native bindings initialize, on the game thread.
    pub(crate) unsafe fn initialize() {
        unchained_sdk::macros::require_game_thread!();
        PlayfabCache::global().initialize_with(|| {
            let name = unsafe { FName::new(&FString::from("PlayFab")) };
            NonNull::new(unsafe { IOnlineSubsystem::Get(&name) }.cast_mut())
        });
    }

    pub(crate) fn shutdown() {
        unchained_sdk::macros::require_game_thread!();
        PlayfabCache::global().close();
    }

    /// Lend the subsystem to a game-thread operation without holding the cache lock.
    pub(crate) fn with<T>(use_subsystem: impl FnOnce(&Self) -> Option<T>) -> Option<T> {
        unchained_sdk::macros::require_game_thread!(None);
        use_subsystem(&PlayfabCache::global().get()?)
    }

    /// # Safety
    /// Call on the game thread; drop the returned interface there.
    pub(crate) unsafe fn get_identity(&self) -> Option<PlayfabIdentity> {
        let interface = ThreadSafeSharedPtr::from_native_output(|out| unsafe {
            self.subsystem.as_ptr().GetIdentityInterface(out);
        })?;
        Some(PlayfabIdentity::new(interface))
    }

    /// Copy an active named session without retaining a pointer into the session list.
    /// # Safety
    /// Call on the game thread.
    pub(super) unsafe fn get_session(&self, name: &str) -> Option<PlayfabSession> {
        const TICKET_STORAGE_LIMIT: usize = 32 * 1024 + 1;
        let interface = ThreadSafeSharedPtr::from_native_output(|out| unsafe {
            self.subsystem.as_ptr().GetSessionInterface(out);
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
    fn access_requires_the_game_thread() {
        assert_eq!(Playfab::with(|_| panic!("called before engine init")), None::<()>);
    }

    #[test]
    fn shutdown_during_lookup_does_not_publish_the_pointer() {
        let cache = PlayfabCache::new();
        cache.initialize_with(|| {
            cache.close();
            Some(NonNull::dangling())
        });
        assert!(cache.get().is_none());
    }

    #[test]
    fn subsystem_lookup_runs_once_even_if_unavailable() {
        for result in [Some(NonNull::dangling()), None] {
            let cache = PlayfabCache::new();
            assert!(cache.get().is_none());
            cache.initialize_with(|| {
                assert!(cache.get().is_none());
                cache.initialize_with(|| panic!("reentrant lookup"));
                result
            });
            assert_eq!(cache.get().map(|playfab| playfab.subsystem), result);
            cache.initialize_with(|| panic!("duplicate lookup"));
            assert_eq!(cache.get().map(|playfab| playfab.subsystem), result);
            cache.close();
            cache.initialize_with(|| panic!("lookup after shutdown"));
            assert!(cache.get().is_none());
        }
    }
}
