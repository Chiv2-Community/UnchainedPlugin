//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Core/Public/Math/Vector2D.h>.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct FVector2D {
    pub x: f32,
    pub y: f32,
}
