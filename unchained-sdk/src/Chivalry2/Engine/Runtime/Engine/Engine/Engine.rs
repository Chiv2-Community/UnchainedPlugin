//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/Engine.h>.
use super::Font::UFont;
use binary_bloodhound::BinaryMatcher;
use unchained_macros_patternsleuth::define_custom_resolver;

// Independent callers, outside the scrollback renderer. Resolve their CALL targets.
define_custom_resolver!(UEngine__GetSmallFont, using(), |_scope| {
    BinaryMatcher::patterns(["E8 | ?? ?? ?? ?? 48 85 C0 74 ?? 49 3B 87 ?? ?? ?? ?? 74 ?? 48"])?
        .rip4()
        .ensure_one()
});
define_custom_resolver!(UEngine__GetLargeFont, using(), |_scope| {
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

/// Publish both accessors on demand and return their native entries for call-site checks.
/// # Safety
/// The scan context must describe the live game image. Run during quiescent initialization.
pub async unsafe fn bind_font_accessors(
    ctx: &patternsleuth::resolvers::AsyncContext<'_>,
) -> Result<(u64, u64), String> {
    let small = ctx
        .resolve(UEngine__GetSmallFont::resolver())
        .await
        .map_err(|e| e.to_string())?
        .0;
    let large = ctx
        .resolve(UEngine__GetLargeFont::resolver())
        .await
        .map_err(|e| e.to_string())?
        .0;
    for (binding, address) in [
        (UEngine::__UNCHAINED_TARGET_GetSmallFont.binding(), small),
        (UEngine::__UNCHAINED_TARGET_GetLargeFont.binding(), large),
    ] {
        let address = std::num::NonZeroUsize::new(address as usize).ok_or("null font accessor")?;
        unsafe {
            binding.initialize_address(address)?;
        }
    }
    Ok((small, large))
}
