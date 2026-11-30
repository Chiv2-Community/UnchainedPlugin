//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/Font.h>.
use crate::Chivalry2::Engine::*;

#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
pub struct UFont {
    #[inherit]
    pub base: UObject,
    _to_legacy_font_size: [u8; 0x114],
    pub LegacyFontSize: i32,
    pub LegacyFontName: FName,
}
