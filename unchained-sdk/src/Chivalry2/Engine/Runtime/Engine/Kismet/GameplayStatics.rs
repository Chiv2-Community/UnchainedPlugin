//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Kismet/GameplayStatics.h>.

use crate::Chivalry2::Engine::FString;
use crate::Chivalry2::Engine::TArray;
use crate::Chivalry2::Engine::UClass;
use crate::Chivalry2::Engine::UObject;
use crate::Chivalry2::Engine::USaveGame;

define_pattern_resolver!(UGameplayStatics__GrabOption, [
    "48 89 5C 24 10 48 89 74 24 18 48 89 7C 24 20 55 41 54 41 55 41 56 41 57 48 8B EC 48 83 EC 50 33 C0 4C 8B FA 48 8B D9 48 89 45 F0 48 8D 4D F0 48 89 45 F8 8D 50 02"
]);
define_pattern_resolver!(UGameplayStatics__GetKeyValue, [
    "40 53 57 41 55 41 56 41 57 48 83 EC 50 49 8B F8 C7 44 24 20 FF FF FF FF 4C 8B F2 45 33 C0 48 8D 15 ?? ?? ?? ?? 45 33 C9 4C 8B F9"
]);

/// Static native helpers only; this is not a UObject instance layout.
#[unchained_macros_core::runtime_bindings]
pub struct UGameplayStatics {
    _private: (),
}

#[unchained_macros_core::runtime_bindings]
impl UGameplayStatics {
    /// Consume one `?`-prefixed option without normalizing away duplicates.
    /// # Safety
    /// Both strings are live, writable and exclusively borrowed; game-thread only.
    #[unchained_macros_core::bind_resolved_func(UGameplayStatics__GrabOption)]
    pub unsafe fn GrabOption(options: *mut FString, result: *mut FString) -> bool {}

    /// # Safety
    /// Pair is readable; key and value are distinct writable FString outputs.
    #[unchained_macros_core::bind_resolved_func(UGameplayStatics__GetKeyValue)]
    pub unsafe fn GetKeyValue(pair: *const FString, key: *mut FString, value: *mut FString) {}
}

impl UGameplayStatics {
    /// Enumerate native option pairs without FURL's duplicate-key replacement.
    /// Storage and pair limits bound the native iterator's repeated copies.
    /// # Safety
    /// Bindings must be initialized; call on the game thread with readable input.
    pub unsafe fn option_pairs(options: &FString, budget: usize, max_pairs: usize) -> Option<Vec<(String, String)>> {
        if options.is_empty() {
            return Some(Vec::new());
        }
        let storage_limit = budget.checked_add(1)?;
        let text = options.copy_to_string_bounded(storage_limit).ok()?;
        let mut remaining = FString::from(text.as_str());
        let mut pairs = Vec::new();
        loop {
            let mut pair = FString::new();
            if !unsafe { Self::GrabOption(&mut remaining, &mut pair) } {
                break;
            }
            if pairs.len() >= max_pairs {
                return None;
            }
            let mut key = FString::new();
            let mut value = FString::new();
            unsafe {
                Self::GetKeyValue(&pair, &mut key, &mut value);
            }
            let key = if key.is_empty() {
                String::new()
            } else {
                key.copy_to_string_bounded(storage_limit).ok()?
            };
            let value = if value.is_empty() {
                String::new()
            } else {
                value.copy_to_string_bounded(storage_limit).ok()?
            };
            pairs.push((key, value));
        }
        Some(pairs)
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
