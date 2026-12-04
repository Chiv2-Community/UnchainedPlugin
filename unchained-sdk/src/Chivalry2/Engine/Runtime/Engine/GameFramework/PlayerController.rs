//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/GameFramework/PlayerController.h>.

use crate::Chivalry2::Engine::FGuid;
use crate::Chivalry2::Engine::FName;
use crate::Chivalry2::Engine::FString;
use crate::Chivalry2::Engine::UObjectType;
use crate::Chivalry2::Engine::*;

define_pattern_resolver!(
    AuthenticateConsoleCommandCaller,
    ["74 ?? 40 32 FF E9 ?? ?? ?? ?? 49 8B 4D"]
);

define_pattern_resolver!(APlayerController__ClientMessage, [
    "4C 8B DC 48 83 EC 58 33 C0 49 89 5B 08 49 89 73 18 49 8B D8 49 89 43 C8 48 8B F1 49 89 43 D0 49 89 43 D8 49 8D 43"
]);

define_pattern_resolver!(
    APlayerController__ClientTravelInternal,
    ["4C 8B DC 48 83 EC 58 33 C0 49 89 5B 08 49 89 6B 10 41 0F B6 E9 49 89 73 18 48"]
);

/// Partial native controller layout through Player; later fields are omitted.
#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
#[derive(Debug)]
pub struct APlayerController {
    #[inherit]
    pub base: crate::Chivalry2::Engine::AController,
    pub player: *mut UPlayer, // 0x02D0
}

#[unchained_macros_core::runtime_bindings]
impl APlayerController {
    /// Calls the generated RPC wrapper through ProcessEvent, not the implementation directly.
    /// Native RPC implementation: `APlayerController::ClientMessage_Implementation`
    ///
    /// # Safety
    /// Self must be a live controller; S must point to a live native string.
    #[unchained_macros_core::bind_resolved_func(APlayerController__ClientMessage)]
    pub unsafe fn ClientMessage(self: *mut Self, S: *mut FString, Type: FName, MsgLifeTime: f32) {}

    /// Client travel RPC. Its implementation calls `PreClientTravel`, then normally
    /// forwards to `UEngine::SetClientTravel`. Seamless `TRAVEL_Relative` calls
    /// `UWorld::SeamlessTravel` directly, so the plugin cancels pending admission
    /// and invalidates its cached world here for that path.
    #[unchained_macros_core::bind_resolved_func(APlayerController__ClientTravelInternal)]
    pub unsafe fn ClientTravelInternal(
        self: *mut Self,
        url: *mut FString,
        travel_type: crate::Chivalry2::Engine::ETravelType,
        seamless: bool,
        guid: *mut FGuid,
    ) {
    }
}

unsafe impl UObjectType for APlayerController {
    const CLASS_NAME: &'static str = "PlayerController";
}
