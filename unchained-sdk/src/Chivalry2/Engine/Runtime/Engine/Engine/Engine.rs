//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/Engine.h>.
use super::Font::UFont;
use binary_bloodhound::BinaryMatcher;
use unchained_macros_patternsleuth::define_custom_resolver;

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

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct UEngine {
    _opaque: [u8; 0],
}

#[unchained_macros_core::runtime_bindings]
impl UEngine {
    /// # Safety
    /// Requires initialized bindings and a live GEngine. The returned font is borrowed.
    #[unchained_macros_core::bind_resolved_func(UEngine__GetSmallFont)]
    pub unsafe fn GetSmallFont() -> *mut UFont {}

    /// # Safety
    /// Requires initialized bindings and a live GEngine. The returned font is borrowed.
    #[unchained_macros_core::bind_resolved_func(UEngine__GetLargeFont)]
    pub unsafe fn GetLargeFont() -> *mut UFont {}
}

use crate::Chivalry2::Engine::FName;
use patternsleuth::MemoryTrait;
// Decode both rel32 operands of the DefaultRegularFont construction call site.
unchained_macros_patternsleuth::define_custom_resolver!(CreateDefaultFont, {
    BinaryMatcher::capture_patterns(["48 8D 15 [ ?? ?? ?? ?? ] 48 8D 4C 24 ?? 48 8B 18 E8 ?? ?? ?? ?? 41 B9 ?? ?? ?? ?? 4C 8B C3 48 8B CF 48 8B 10 E8 [ ?? ?? ?? ?? ]"])?
        .with_context().try_map_filter(|(ctx, node)| {
            let name = ctx.image().memory.read_string(node.captures[0].rip4()?)?;
            if name != "DefaultRegularFont" { return Ok(None); }
            Ok(Some(node.captures[1].rip4()?))
        }).ensure_one()
});

// Native helper closure inside UEngine::InitializeObjectReferences (x64).
#[unchained_macros_core::bind_resolved_func(CreateDefaultFont)]
pub unsafe fn create_default_font(closure: *const u8, name: FName, face: FName, size: i32) -> *mut UFont {}
