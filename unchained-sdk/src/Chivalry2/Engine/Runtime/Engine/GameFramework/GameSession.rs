//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/GameFramework/GameSession.h>.

use crate::Chivalry2::Engine::{APlayerController, FText};

define_pattern_resolver!(
    AGameSession__KickPlayer,
    ["48 89 5C 24 08 48 89 74 24 10 57 48 83 EC 20 49 8B F0 48 8B DA 48 85 D2 74 6F 48 8B BA D0 02 00 00"]
);

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct AGameSession {
    _opaque: [u8; 0],
}

#[unchained_macros_core::runtime_bindings]
impl AGameSession {
    #[unchained_macros_core::bind_resolved_func(AGameSession__KickPlayer)]
    pub unsafe fn KickPlayer(self: *mut Self, player: *mut APlayerController, reason: *const FText) -> bool {}
}
