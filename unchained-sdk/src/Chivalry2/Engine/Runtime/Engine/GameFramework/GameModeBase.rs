//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/GameFramework/GameModeBase.h>.

#[cfg(feature = "server_registration")]
use crate::Chivalry2::Engine::{APlayerController, FString, FUniqueNetIdRepl, UPlayer};

define_pattern_resolver!(AGameModeBase__Login, [
    "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 41 56 41 57 48 83 EC 40 48 8B F1 4D 8B F9 48 8B 89 B0 02 00 00 45 8B F0"
]);

/// Opaque engine-owned game mode.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct AGameModeBase {
    _opaque: [u8; 0],
}

#[cfg(feature = "server_registration")]
#[unchained_macros_core::runtime_bindings]
impl AGameModeBase {
    /// Borrowed inputs and writable FString error output; game-thread only.
    /// ENetRole is a native 32-bit enum here, not its packed actor field.
    #[unchained_macros_core::bind_resolved_func(AGameModeBase__Login)]
    pub unsafe fn Login(
        self: *mut Self,
        player: *mut UPlayer,
        remote_role: u32,
        portal: *const FString,
        options: *const FString,
        unique_id: *const FUniqueNetIdRepl,
        error: *mut FString,
    ) -> *mut APlayerController {
    }
}
