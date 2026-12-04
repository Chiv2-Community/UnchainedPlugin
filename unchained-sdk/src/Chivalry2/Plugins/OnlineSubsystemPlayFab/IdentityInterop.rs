//! PlayFab selection and owned account handles for UE online interfaces.
use crate::Chivalry2::Engine::Plugins::Online::OnlineSubsystem::{
    IOnlineSubsystem, Interfaces::OnlineIdentityInterface::IOnlineIdentity,
};
use crate::Chivalry2::Engine::{FName, FString, FUniqueNetId, ThreadSafeSharedPtr};
// UTF-16 units; native storage includes the terminator.
const AUTH_TOKEN_CONTENT_LIMIT: usize = 8 * 1024;
const AUTH_TOKEN_STORAGE_LIMIT: usize = AUTH_TOKEN_CONTENT_LIMIT + 1;

pub(super) unsafe fn playfab_subsystem() -> Option<std::ptr::NonNull<IOnlineSubsystem>> {
    let name = unsafe { FName::new(&FString::from("PlayFab")) };
    std::ptr::NonNull::new(unsafe { IOnlineSubsystem::Get(&name) }.cast_mut())
}

/// Owned identity-interface handle, distinct from a unique-player-ID handle.
/// Rust ownership wrapper; not a declaration of native object layout.
pub struct OnlineIdentity(ThreadSafeSharedPtr);

/// Owned unique-player-ID handle. Keep on the game thread.
pub struct OnlinePlayerId(ThreadSafeSharedPtr);

impl OnlinePlayerId {
    pub fn as_shared_ptr(&self) -> &ThreadSafeSharedPtr {
        &self.0
    }
}

impl OnlineIdentity {
    /// Get identity interface; callers must have initialized native bindings.
    pub unsafe fn playfab() -> Option<Self> {
        let subsystem = unsafe { playfab_subsystem() }?;
        let mut output = ThreadSafeSharedPtr::default();
        unsafe {
            subsystem.as_ptr().GetIdentityInterface(&mut output);
        }
        (!output.object.is_null()).then_some(Self(output))
    }
    pub unsafe fn auth_token(&self) -> Option<String> {
        let mut text = FString::new();
        unsafe {
            self.0.object.cast::<IOnlineIdentity>().GetAuthToken(&mut text, 0);
        }
        text.copy_to_string_bounded(AUTH_TOKEN_STORAGE_LIMIT)
            .ok()
            .filter(|value| !value.is_empty())
    }
    /// Use the verified FString overload at +0x100 (not the byte-buffer overload).
    pub unsafe fn create_player_id(&self, value: &str) -> Option<OnlinePlayerId> {
        let mut output = ThreadSafeSharedPtr::default();
        unsafe {
            self.0
                .object
                .cast::<IOnlineIdentity>()
                .CreateUniquePlayerId(&mut output, &FString::from(value));
        }
        let id = unsafe { output.object.cast::<FUniqueNetId>().as_ref() }?;
        if !unsafe { id.IsValid() } {
            return None;
        }
        let actual = unsafe { id.to_native_string() };
        (actual == value).then_some(OnlinePlayerId(output))
    }
}
