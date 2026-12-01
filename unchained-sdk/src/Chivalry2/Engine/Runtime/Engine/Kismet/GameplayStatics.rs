//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Kismet/GameplayStatics.h>.

use crate::Chivalry2::Engine::FString;
use crate::Chivalry2::Engine::TArray;
use crate::Chivalry2::Engine::UClass;
use crate::Chivalry2::Engine::UObject;
use crate::Chivalry2::Engine::USaveGame;
use std::mem::{ManuallyDrop, MaybeUninit};

define_pattern_resolver!(UGameplayStatics__ParseOption, [
    "4C 8B DC 49 89 5B 08 49 89 7B 10 41 56 48 83 EC 50 33 C0 4C 8B F2 48 89 01 49 8D 53 E8 48 89 41 08 48 8B D9 49 8B CE 49 89 43 E8 49 8B F8 49 89 43 F0"
]);
define_pattern_resolver!(UGameplayStatics__HasOption, [
    "4C 8B DC 49 89 5B 08 49 89 73 10 57 48 83 EC 50 33 C0 48 8B FA 49 8D 53 C8 49 89 43 C8 49 89 43 D0 48 8B F1 49 89 43 D8 49 89 43 E0 49 89 43 E8 49 89 43 F0"
]);

/// Static native helpers only; this is not a UObject instance layout.
#[unchained_macros_core::runtime_bindings]
pub struct UGameplayStatics {
    _private: (),
}

#[unchained_macros_core::runtime_bindings]
impl UGameplayStatics {
    /// Native first-match lookup, with explicit hidden FString return storage.
    /// # Safety
    /// Result is uninitialized writable storage. Options transfers an owned
    /// native FString copy: the callee destroys it. Key is borrowed. Game-thread only.
    #[unchained_macros_core::bind_resolved_func(UGameplayStatics__ParseOption)]
    pub unsafe fn ParseOption(
        result: *mut FString,
        #[native_by_value] options: *mut FString,
        key: *const FString,
    ) -> *mut FString {
    }

    /// # Safety
    /// Options transfers an owned native FString copy which the callee destroys;
    /// key is borrowed. Game-thread only.
    #[unchained_macros_core::bind_resolved_func(UGameplayStatics__HasOption)]
    pub unsafe fn HasOption(#[native_by_value] options: *mut FString, key: *const FString) -> bool {}
}

impl UGameplayStatics {
    /// Own the native by-value argument and hidden result storage.
    /// # Safety
    /// Native bindings must be initialized; game-thread only with a live key.
    pub unsafe fn parse_option(options: FString, key: &FString) -> FString {
        let mut options = ManuallyDrop::new(options);
        let mut output = MaybeUninit::<FString>::uninit();
        unsafe {
            Self::ParseOption(output.as_mut_ptr(), &mut *options, key);
            output.assume_init()
        }
    }

    /// Transfer the native by-value argument without a second Rust destructor.
    /// # Safety
    /// Native bindings must be initialized; game-thread only with a live key.
    pub unsafe fn has_option(options: FString, key: &FString) -> bool {
        let mut options = ManuallyDrop::new(options);
        unsafe { Self::HasOption(&mut *options, key) }
    }
}

#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Engine.GameplayStatics")]
impl UGameplayStatics {
    /// Borrowed controller in the supplied live world; game-thread only.
    pub unsafe fn GetPlayerController(
        context: *const UObject,
        index: i32,
    ) -> *mut crate::Chivalry2::Engine::APlayerController {
    }
    /// # Safety
    /// Call on the engine thread with live context/class pointers and writable
    /// engine-compatible array storage. Entries are borrowed native actors.
    pub unsafe fn GetAllActorsOfClass(
        context: *const UObject,
        actor_class: *mut UClass,
        output: *mut TArray<*mut UObject>,
    ) {
    }

    pub unsafe fn LoadGameFromSlot<'a>(slot: &'a FString, index: i32) -> *mut USaveGame {}

    pub unsafe fn SaveGameToSlot<'a>(game: *mut USaveGame, slot: &'a FString, index: i32) -> bool {}
}
