use super::playfab_subsystem;
use crate::Chivalry2::Engine::Plugins::Online::OnlineSubsystem::{
    Interfaces::OnlineSessionInterface::IOnlineSession, OnlineSessionSettings::FNamedOnlineSession,
};
use crate::Chivalry2::Engine::{FName, ThreadSafeSharedPtr};

/// Borrow a named PlayFab session while its session interface is retained.
/// # Safety
/// Native bindings must be ready; game-thread only. The PlayFab session
/// interface must own its native FOnlineSessionInfoPlayFab specialization.
pub unsafe fn with_named_session<T>(name: FName, read: impl FnOnce(&FNamedOnlineSession) -> Option<T>) -> Option<T> {
    let subsystem = unsafe { playfab_subsystem() }?;
    let mut session = ThreadSafeSharedPtr::default();
    unsafe { subsystem.as_ptr().GetSessionInterface(&mut session) };
    if session.object.is_null() {
        return None;
    }
    let named = unsafe { session.object.cast::<IOnlineSession>().GetNamedSession(name).as_ref() }?;
    read(named)
}
