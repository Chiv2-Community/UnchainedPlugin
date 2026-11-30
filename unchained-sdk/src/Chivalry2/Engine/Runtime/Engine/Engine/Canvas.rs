//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/Canvas.h>.
use crate::Chivalry2::Engine::{FLinearColor, FString, FVector2D, UFont};
use binary_bloodhound::BinaryMatcher;

define_custom_resolver!(UCanvas__StrLen, {
    BinaryMatcher::patterns(["4C 8D 44 24 40 49 8B D4 49 8B CF E8 | ?? ?? ?? ?? 48 8B 4C 24 40"])?
        .rip4()
        .ensure_one()
});

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct UCanvas {
    _prefix: [u8; 0x30],
    pub clip_x: f32,
    pub clip_y: f32,
    _to_canvas: [u8; 0x230],
    canvas: *const FCanvas,
}

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
struct FCanvas {
    _prefix: [u8; 0x94],
    stereo_rendering: u8,
    _to_scale: [u8; 15],
    dpi_scale: f32,
}

#[unchained_macros_core::runtime_bindings]
impl UCanvas {
    /// # Safety
    /// Requires a live drawing canvas, font, string and distinct writable dimensions.
    #[unchained_macros_core::bind_resolved_func(UCanvas__StrLen)]
    pub unsafe fn StrLen(
        self: *mut Self,
        font: *const UFont,
        text: *const FString,
        x: *mut f32,
        y: *mut f32,
        dpi_aware: bool,
    ) {
    }
}

impl UCanvas {
    /// # Safety
    /// The inner drawing canvas must be live for this render pass.
    pub unsafe fn dpi_scale(&self) -> Option<f32> {
        let canvas = self.canvas.as_ref()?;
        Some(if canvas.stereo_rendering != 0 {
            1.0
        } else {
            canvas.dpi_scale
        })
    }
}

#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Engine.Canvas")]
impl UCanvas {
    /// # Safety
    /// Game-thread drawing only. The font and string must remain live throughout the call.
    pub unsafe fn K2_DrawText(
        self: *mut Self,
        font: *mut UFont,
        text: *const FString,
        position: FVector2D,
        scale: FVector2D,
        color: FLinearColor,
        kerning: f32,
        shadow: FLinearColor,
        shadow_offset: FVector2D,
        center_x: bool,
        center_y: bool,
        outlined: bool,
        outline: FLinearColor,
    ) {
    }

    /// # Safety
    /// Game-thread drawing only. A null texture selects the engine white texture.
    pub unsafe fn K2_DrawTexture(
        self: *mut Self,
        texture: *mut core::ffi::c_void,
        position: FVector2D,
        size: FVector2D,
        uv: FVector2D,
        uv_size: FVector2D,
        color: FLinearColor,
        blend_mode: u8,
        rotation: f32,
        pivot: FVector2D,
    ) {
    }

    /// # Safety
    /// On the game thread, pass a live canvas, font and string, and writable return storage.
    pub unsafe fn K2_TextSize(
        self: *mut Self,
        output: *mut FVector2D,
        font: *mut UFont,
        text: *const FString,
        scale: FVector2D,
    ) -> *mut FVector2D {
    }
}
