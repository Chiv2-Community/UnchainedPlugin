//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/GameFramework/GameMode.h>.

#[cfg(feature = "server_registration")]
use crate::Chivalry2::Engine::APlayerController;
use crate::Chivalry2::Engine::{APlayerState, FName, TArray};

define_pattern_resolver!(
    AGameMode__FindInactivePlayer,
    ["48 89 4C 24 08 41 54 41 55 41 56 48 81 EC 80 00 00 00 45 33 E4 4C 8B EA 44 89 A4 24 B0 00 00 00 4C 8B F1"]
);

define_pattern_resolver!(
    AGameMode__SetMatchState,
    ["48 89 5C 24 ?? 56 48 83 EC 20 48 8B DA 48 8B F1 48 39 91 ?? ?? ?? ??"]
);

/// Native prefix through InactivePlayerArray; later fields are omitted.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct AGameMode {
    _prefix: [u8; 0x320],
    pub inactive_player_array: TArray<*mut APlayerState>,
}

#[unchained_macros_core::runtime_bindings]
impl AGameMode {
    /// # Safety
    /// Live mode/controller with a PlayerState, exclusively accessed on the game thread.
    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(AGameMode__FindInactivePlayer)]
    pub unsafe fn FindInactivePlayer(self: *mut Self, controller: *mut APlayerController) -> bool {}
    #[unchained_macros_core::bind_resolved_func(AGameMode__SetMatchState)]
    pub unsafe fn SetMatchState(self: *mut Self, state: FName) {}
}
