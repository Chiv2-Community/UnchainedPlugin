//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Plugins/Online/OnlineSubsystem/Source/Public/OnlineSubsystem.h>.
use super::Interfaces::{OnlineIdentityInterface::IOnlineIdentity, OnlineSessionInterface::IOnlineSession};
use crate::Chivalry2::Engine::{FName, ThreadSafeSharedPtr};

define_pattern_resolver!(IOnlineSubsystem__Get, [
    "48 89 5C 24 08 57 48 83 EC 20 65 48 8B 04 25 58 00 00 00 48 8B F9 8B 15 ?? ?? ?? ?? B9 78 00 00 00 48 8B 14 D0 8B 04 11 39 05 ?? ?? ?? ?? 7F 31"
]);

#[rust_ctables::cpp_struct]
pub struct IOnlineSubsystem {
    #[vtable(
        offset(0x20);
        GetSessionInterface(self: *const Self, output: *mut ThreadSafeSharedPtr<IOnlineSession>) -> *mut ThreadSafeSharedPtr<IOnlineSession>;
        offset(0x80);
        GetIdentityInterface(self: *const Self, output: *mut ThreadSafeSharedPtr<IOnlineIdentity>) -> *mut ThreadSafeSharedPtr<IOnlineIdentity>;
    )]
    vtable: *const (),
}

#[unchained_macros_core::runtime_bindings]
impl IOnlineSubsystem {
    #[unchained_macros_core::bind_resolved_func(IOnlineSubsystem__Get)]
    pub unsafe fn Get(name: *const FName) -> *const Self {}
}
