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

/// Partial native controller layout through Player; later fields are omitted.
#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
#[derive(Debug)]
pub struct APlayerController {
    #[inherit]
    pub base: crate::Chivalry2::Engine::AController,
    pub player: *mut UPlayer, // 0x02D0
}

#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Engine.PlayerController")]
impl APlayerController {
    /// # Safety
    /// Call on the game thread with a live controller and borrowed native string.
    #[rpc]
    pub unsafe fn ClientMessage(self: *mut Self, S: *mut FString, Type: FName, MsgLifeTime: f32) {}

    /// Client travel RPC. Its implementation calls `PreClientTravel`, then normally
    /// forwards to `UEngine::SetClientTravel`. Seamless `TRAVEL_Relative` calls
    /// `UWorld::SeamlessTravel` directly, so the plugin cancels pending admission
    /// and invalidates its cached world here for that path.
    ///
    /// # Safety
    /// Call on the game thread with a live controller, borrowed URL and a
    /// caller-provided copy of the 16-byte map package GUID.
    #[rpc]
    pub unsafe fn ClientTravelInternal(
        self: *mut Self,
        url: *mut FString,
        travel_type: crate::Chivalry2::Engine::ETravelType,
        seamless: bool,
        #[native_by_value] guid: *mut FGuid,
    ) {
    }
}

unsafe impl UObjectType for APlayerController {
    const CLASS_NAME: &'static str = "PlayerController";
}
