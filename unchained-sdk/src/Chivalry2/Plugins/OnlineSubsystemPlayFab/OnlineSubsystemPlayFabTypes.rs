//! Public counterpart: <https://github.com/PlayFab/PlayFabMultiplayerUnreal/blob/main/Source/Public/OnlineSubsystemPlayFabTypes.h>.

use crate::Chivalry2::Engine::FString;

/// Partial layout recovered from Chivalry 2's PlayFab session implementation.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct FOnlineSessionInfoPlayFab {
    _prefix: [u8; 0x60],
    pub address: FString,
    pub ticket: FString,
}

const _: () = {
    assert!(std::mem::offset_of!(FOnlineSessionInfoPlayFab, address) == 0x60);
    assert!(std::mem::offset_of!(FOnlineSessionInfoPlayFab, ticket) == 0x70);
};
