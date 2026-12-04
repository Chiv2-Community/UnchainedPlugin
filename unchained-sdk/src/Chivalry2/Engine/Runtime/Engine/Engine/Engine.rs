//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/Engine.h>.
use super::Font::UFont;
use crate::Chivalry2::Engine::FName;
use binary_bloodhound::BinaryMatcher;
use patternsleuth::MemoryTrait;
use unchained_macros_patternsleuth::define_custom_resolver;

define_pattern_resolver!(UEngine__SetClientTravel, [
    "40 57 48 83 EC 20 48 8B 81 58 0C 00 00 48 63 89 60 0C 00 00 48 89 6C 24 38 49 8B E8 48 89 74 24 40 4C 89 74 24 48 45 8B F1"
]);

define_pattern_resolver!(UEngine__LastURLFromWorld, [
    "48 83 EC 28 48 8B 81 58 0C 00 00 48 63 89 60 0C 00 00 48 8D 0C C8 48 3B C1 74 1A 0F 1F 44 00 00 4C 8B 00 49 39 90 78 02 00 00 74 22 48 83 C0 08 48 3B C1 75 EB 48 8B 0D ?? ?? ?? ?? 33 D2 E8 ?? ?? ?? ?? 48 05 D0 00 00 00"
]);

// Independent callers, outside the scrollback renderer. Resolve their CALL targets.
define_custom_resolver!(UEngine__GetSmallFont, {
    BinaryMatcher::patterns(["E8 | ?? ?? ?? ?? 48 85 C0 74 ?? 49 3B 87 ?? ?? ?? ?? 74 ?? 48"])?
        .rip4()
        .ensure_one()
});
define_custom_resolver!(UEngine__GetLargeFont, {
    BinaryMatcher::patterns(["E8 | ?? ?? ?? ?? 4C 8B F8 E8 ?? ?? ?? ?? 0F 10 05 ?? ?? ?? ??"])?
        .rip4()
        .ensure_one()
});

// Decode both rel32 operands of the DefaultRegularFont construction call site.
define_custom_resolver!(UEngine__InitializeObjectReferences_CreateFontObjectFromDefaultFont, {
    BinaryMatcher::capture_patterns(["48 8D 15 [ ?? ?? ?? ?? ] 48 8D 4C 24 ?? 48 8B 18 E8 ?? ?? ?? ?? 41 B9 ?? ?? ?? ?? 4C 8B C3 48 8B CF 48 8B 10 E8 [ ?? ?? ?? ?? ]"])?
        .with_context().try_map_filter(|(ctx, node)| {
            let name = ctx.image().memory.read_string(node.captures[0].rip4()?)?;
            if name != "DefaultRegularFont" { return Ok(None); }
            Ok(Some(node.captures[1].rip4()?))
        }).ensure_one()
});

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct UEngine {
    _opaque: [u8; 0],
}

#[unchained_macros_core::runtime_bindings]
impl UEngine {
    /// Borrows the world's last URL from its engine context.
    /// # Safety
    /// Call on the game thread with a live engine and a world registered with it.
    /// Do not retain the pointer across travel or a call that can change the context.
    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(UEngine__LastURLFromWorld)]
    pub unsafe fn LastURLFromWorld(
        self: *mut Self,
        world: *mut crate::Chivalry2::Engine::UWorld,
    ) -> *const crate::Chivalry2::Engine::FURL {
    }

    /// Borrowed NUL-terminated TCHAR URL. ETravelType is a 32-bit native enum.
    /// Queues travel for the next engine tick. Both console `open` and ordinary
    /// `APlayerController::ClientTravelInternal` reach this point, where the plugin
    /// checks admission before travel. Seamless relative travel bypasses it.
    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(UEngine__SetClientTravel)]
    pub unsafe fn SetClientTravel(
        self: *mut Self,
        world: *mut crate::Chivalry2::Engine::UWorld,
        url: *const crate::Chivalry2::Engine::TCHAR,
        travel_type: crate::Chivalry2::Engine::ETravelType,
    ) {
    }
    /// # Safety
    /// Requires initialized bindings and a live GEngine. The returned font is borrowed.
    #[unchained_macros_core::bind_resolved_func(UEngine__GetSmallFont)]
    pub unsafe fn GetSmallFont() -> *mut UFont {}

    /// # Safety
    /// Requires initialized bindings and a live GEngine. The returned font is borrowed.
    #[unchained_macros_core::bind_resolved_func(UEngine__GetLargeFont)]
    pub unsafe fn GetLargeFont() -> *mut UFont {}

    /// # Safety
    /// Call on the game thread. `closure` points to the empty native lambda object.
    #[unchained_macros_core::bind_resolved_func(UEngine__InitializeObjectReferences_CreateFontObjectFromDefaultFont)]
    pub unsafe fn InitializeObjectReferences_CreateFontObjectFromDefaultFont(
        closure: *const u8,
        name: FName,
        face: FName,
        size: i32,
    ) -> *mut UFont {
    }
}
