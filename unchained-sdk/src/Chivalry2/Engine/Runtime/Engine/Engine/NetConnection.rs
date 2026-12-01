//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/NetConnection.h>.

/// Opaque engine-owned connection. Its UObject base is at offset zero.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct UNetConnection {
    _opaque: [u8; 0],
}

// SAFETY: The native UObject base is at offset zero.
unsafe impl crate::Chivalry2::Engine::UObjectType for UNetConnection {
    const CLASS_NAME: &'static str = "NetConnection";
}
