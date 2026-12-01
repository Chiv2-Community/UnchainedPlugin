//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/GameFramework/OnlineReplStructs.h>.

use crate::Chivalry2::Engine::*;

#[cfg(feature = "server_registration")]
use crate::Chivalry2::Plugins::OnlineSubsystemPlayFab::IdentityInterop::OnlineSharedPtr;
use std::os::raw::c_void;

define_pattern_resolver!(
    FUniqueNetIdRepl__SetUniqueNetId,
    ["48 89 5C 24 10 57 48 83 EC 30 48 8B D9 C7 41 20 00 00 00 00 48 83 C1 18 48 8B FA 83 79 0C 00 74 07 33 D2"]
);

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct FUniqueNetIdRepl {
    pub(crate) vtable: *const usize,       // 0x0000
    pub id: *const FUniqueNetId,           // 0x0008 (shared pointer)
    pub reference_controller: *mut c_void, // 0x0010
    pub replication_bytes: TArray<u8>,     // 0x0018
} // Size: 0x28

impl FUniqueNetIdRepl {
    /// Return the native ID text, or None for a missing or invalid ID.
    ///
    /// # Safety
    /// The wrapper must contain a live native FUniqueNetId with the supported
    /// IsValid/ToString ABI. No ownership of the shared object is transferred.
    pub unsafe fn to_native_string(&self) -> Option<String> {
        let object = self.id.as_ref()?;
        if !object.IsValid() {
            return None;
        }
        Some(object.to_native_string())
    }
}

#[cfg(feature = "server_registration")]
#[unchained_macros_core::runtime_bindings]
impl FUniqueNetIdRepl {
    #[unchained_macros_core::bind_resolved_func(FUniqueNetIdRepl__SetUniqueNetId)]
    pub unsafe fn SetUniqueNetId(self: *mut Self, id: *const OnlineSharedPtr) {}
}
