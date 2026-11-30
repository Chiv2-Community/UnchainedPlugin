//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Core/Public/Math/IntPoint.h>.
#[unchained_macros_core::runtime_bindings]
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FIntPoint {
    pub x: i32,
    pub y: i32,
}
