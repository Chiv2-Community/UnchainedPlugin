//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Kismet/KismetSystemLibrary.h>.

use crate::Chivalry2::Engine::UObject;
use crate::Chivalry2::Engine::{FLinearColor, FString, FText};

/// Static helpers only; this is not a UObject instance layout.
#[unchained_macros_core::runtime_bindings]
pub struct UKismetSystemLibrary {
    _private: (),
}

#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Engine.KismetSystemLibrary")]
impl UKismetSystemLibrary {
    /// # Safety
    /// Query a live engine console manager on the game thread.
    pub unsafe fn GetConsoleVariableIntValue(name: *const FString) -> i32 {}

    /// # Safety
    /// Run on the engine thread with a live world-context object.
    pub unsafe fn IsDedicatedServer(context: *mut UObject) -> bool {}

    /// # Safety
    /// Run on the engine thread with a live world-context object.
    pub unsafe fn IsServer(context: *mut UObject) -> bool {}

    /// # Safety
    /// Run on the engine thread with a live world-context object.
    pub unsafe fn IsStandalone(context: *mut UObject) -> bool {}
}

// Verified unique exec wrappers in the supported Steam build. These markers
// expose VM observations, not native-call ABIs or detourable folded bodies.
#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Engine.KismetSystemLibrary", crate::PlatformType::STEAM)]
impl UKismetSystemLibrary {
    #[dummy]
    pub unsafe fn PrintWarning(message: &FString) {}

    #[dummy]
    pub unsafe fn PrintString(
        context: *mut UObject,
        message: &FString,
        print_to_screen: bool,
        print_to_log: bool,
        color: &FLinearColor,
        duration: f32,
    ) {
    }

    #[dummy]
    pub unsafe fn PrintText(
        context: *mut UObject,
        message: &FText,
        print_to_screen: bool,
        print_to_log: bool,
        color: &FLinearColor,
        duration: f32,
    ) {
    }
}
