//! Shipping command lists used by the admin-command lookup, in native storage order.
//! These are process globals, not fields reached through a UTBLConsole object.
use crate::Chivalry2::Engine::{FString, TArray};
use binary_bloodhound::BinaryMatcher;

define_custom_resolver!(ConsoleCommandListsAddress, {
    BinaryMatcher::patterns([
        "48 89 45 67 40 84 FF 0F 85 ?? ?? ?? ?? 48 8B 1D | ?? ?? ?? ?? 4C 63 3D ?? ?? ?? ?? 49 C1 E7 04",
    ])?
    .rip4()
    .ensure_one()
});

#[unchained_macros_core::bind_resolved_value(ConsoleCommandListsAddress, Address)]
pub static ConsoleCommandLists: *mut FConsoleCommandLists;

#[repr(C)]
pub struct FConsoleCommandLists {
    pub client: TArray<FString>,
    pub super_admin_client: TArray<FString>,
    pub super_admin_server: TArray<FString>,
    pub admin_client: TArray<FString>,
    pub admin_server: TArray<FString>,
    pub limited_admin_client: TArray<FString>,
    pub limited_admin_server: TArray<FString>,
}
