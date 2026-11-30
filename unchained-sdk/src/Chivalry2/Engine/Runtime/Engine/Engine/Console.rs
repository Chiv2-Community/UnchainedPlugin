//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/Console.h>.
use super::Canvas::UCanvas;
use crate::Chivalry2::Engine::{FIntPoint, FString, TArray};
use binary_bloodhound::BinaryMatcher;

// Open renders scrollback and then calls PostRender_InputLine(this, canvas, position).
const INPUT_LINE_CALL: &str = "89 44 24 3C 4C 8B 44 24 38 E8 | ?? ?? ?? ?? 48 8B 8D";
define_custom_resolver!(UConsole__PostRender_Console_Open, {
    BinaryMatcher::patterns([INPUT_LINE_CALL])?
        .root_functions()
        .addresses()
        .ensure_one()
});
define_custom_resolver!(UConsole__PostRender_InputLine, {
    BinaryMatcher::patterns([INPUT_LINE_CALL])?.rip4().ensure_one()
});

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct UConsole {
    _prefix: [u8; 0x50],
    pub scrollback: TArray<FString>,
    pub sb_head: i32,
    pub sb_pos: i32,
    _to_settings: [u8; 0xb0],
    pub settings: *const UConsoleSettings,
}

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct UConsoleSettings {
    _prefix: [u8; 0x50],
    pub background_opacity_percentage: f32,
}

#[unchained_macros_core::runtime_bindings]
impl UConsole {
    /// # Safety
    /// Call with the viewport's live console and canvas during game-thread rendering.
    #[unchained_macros_core::bind_resolved_func(UConsole__PostRender_Console_Open)]
    pub unsafe fn PostRender_Console_Open(self: *mut Self, canvas: *mut UCanvas) {}

    /// # Safety
    /// Same rendering contract as `PostRender_Console_Open`; position is in canvas coordinates.
    #[unchained_macros_core::bind_resolved_func(UConsole__PostRender_InputLine)]
    pub unsafe fn PostRender_InputLine(self: *mut Self, canvas: *mut UCanvas, position: FIntPoint) {}
}
