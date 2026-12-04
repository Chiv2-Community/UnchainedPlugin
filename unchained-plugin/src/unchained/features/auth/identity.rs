//! PlayFab selection and owned account handles for UE online interfaces.
use super::playfab_subsystem;
use unchained_sdk::Chivalry2::Engine::Plugins::Online::OnlineSubsystem::Interfaces::OnlineIdentityInterface::IOnlineIdentity;
use unchained_sdk::Chivalry2::Engine::{FString, FUniqueNetId, ThreadSafeSharedPtr};
// UTF-16 units; native storage includes the terminator.
const AUTH_TOKEN_CONTENT_LIMIT: usize = 8 * 1024;
const AUTH_TOKEN_STORAGE_LIMIT: usize = AUTH_TOKEN_CONTENT_LIMIT + 1;

/// Owned unique-player-ID handle. Keep on the game thread.
pub(crate) type OnlinePlayerId = ThreadSafeSharedPtr<FUniqueNetId>;

/// # Safety
/// Call on the game thread with native bindings initialized.
pub(crate) unsafe fn get_playfab_identity() -> Option<ThreadSafeSharedPtr<IOnlineIdentity>> {
    let subsystem = unsafe { playfab_subsystem() }?;
    ThreadSafeSharedPtr::from_native_output(|out| unsafe {
        subsystem.as_ptr().GetIdentityInterface(out);
    })
}

/// # Safety
/// Call on the game thread with a live PlayFab identity interface.
pub(super) unsafe fn get_playfab_auth_token(identity: &ThreadSafeSharedPtr<IOnlineIdentity>) -> Option<String> {
    let mut text = FString::new();
    unsafe {
        identity.Get().GetAuthToken(&mut text, 0);
    }
    text.copy_to_string_bounded(AUTH_TOKEN_STORAGE_LIMIT)
        .ok()
        .filter(|value| !value.is_empty())
}

/// Use the verified FString overload at +0x100 (not the byte-buffer overload).
///
/// # Safety
/// Call on the game thread with a live PlayFab identity interface.
pub(crate) unsafe fn create_playfab_player_id(
    identity: &ThreadSafeSharedPtr<IOnlineIdentity>,
    value: &str,
) -> Option<OnlinePlayerId> {
    let output = ThreadSafeSharedPtr::from_native_output(|out| unsafe {
        identity.Get().CreateUniquePlayerId(out, &FString::from(value));
    })?;
    let id = output.Get();
    if !unsafe { (*id).IsValid() } {
        return None;
    }
    let actual = unsafe { (*id).to_native_string() };
    (actual == value).then_some(output)
}
