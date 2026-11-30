//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/Canvas.h>.
use crate::Chivalry2::Engine::{FString, FVector2D, UFont};

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct UCanvas {
    _opaque: [u8; 0],
}

#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Engine.Canvas")]
impl UCanvas {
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
