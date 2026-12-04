//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/GameFramework/Actor.h>.

define_pattern_resolver!(
    AActor__Destroy,
    ["48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 48 83 EC 20 33 FF 41 0F B6 F0 F6 41 64 10 0F B6 EA 48 8B D9"]
);

// Native AActor size: 0x258; APawn/AController add INavAgentInterface at +0x258.
#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
#[derive(Debug)]
pub struct AActor {
    #[inherit]
    #[vtable(offset(0x4b0); GetNetConnection(self: *const Self) -> *const crate::Chivalry2::Engine::UNetConnection;)]
    pub base: crate::Chivalry2::Engine::UObject,
    _padding_to_owner: [u8; 0xC0],
    pub owner: *mut AActor, // 0x00E8
    _remaining: [u8; 0x168],
}

#[cfg(feature = "server_registration")]
#[unchained_macros_core::runtime_bindings]
impl AActor {
    /// # Safety
    /// Live engine-owned actor; game-thread only. Destruction may invalidate its dependents.
    #[unchained_macros_core::bind_resolved_func(AActor__Destroy)]
    pub unsafe fn Destroy(self: *mut Self, net_force: bool, should_modify_level: bool) -> bool {}
}

// SAFETY: This repr(C) layout models the native class prefix at offset zero.
unsafe impl crate::Chivalry2::Engine::UObjectType for AActor {
    const CLASS_NAME: &'static str = "Actor";
}
