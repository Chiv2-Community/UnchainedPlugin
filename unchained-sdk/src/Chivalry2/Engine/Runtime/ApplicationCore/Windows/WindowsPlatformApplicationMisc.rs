//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/ApplicationCore/Public/Windows/WindowsPlatformApplicationMisc.h>.

use crate::Chivalry2::Engine::TCHAR;

define_pattern_resolver!(FWindowsPlatformApplicationMisc__ClipboardCopy, [
    "48 89 4C 24 08 48 83 EC 78 FF 15 ?? ?? ?? ?? 48 8B C8 FF 15 ?? ?? ?? ?? 85 C0 0F 84 ?? ?? ?? ?? FF 15 ?? ?? ?? ?? 48 8B 84 24 80 00 00 00"
]);

#[unchained_macros_core::runtime_bindings]
pub struct FWindowsPlatformApplicationMisc;

#[unchained_macros_core::runtime_bindings]
impl FWindowsPlatformApplicationMisc {
    /// # Safety
    /// `text` must remain a readable, NUL-terminated UTF-16 string throughout the call.
    #[unchained_macros_core::bind_resolved_func(FWindowsPlatformApplicationMisc__ClipboardCopy)]
    pub unsafe fn ClipboardCopy(text: *const TCHAR) {}
}
