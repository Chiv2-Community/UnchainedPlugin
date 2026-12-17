//! Native owner: FTBLOnlineAccount (presumed TBL online account implementation).
use crate::Chivalry2::Engine::{APlayerState, FString, TArray};

define_pattern_resolver!(FTBLOnlineAccount__OnLoaded, [
    "48 89 5C 24 10 48 89 74 24 18 48 89 7C 24 20 48 89 4C 24 08 55 41 54 41 55 41 56 41 57 48 8B EC 48 83 EC 30 4C 8D 69 60"
]);

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct FTBLOnlineAccount {
    _start: [u8; 0x60],
    pub access_groups: TArray<FString>,
    _before_player: [u8; 0x30],
    pub player_state: *mut APlayerState,
    _end: [u8; 0x10],
}

#[unchained_macros_core::runtime_bindings]
impl FTBLOnlineAccount {
    #[unchained_macros_core::bind_resolved_func(FTBLOnlineAccount__OnLoaded)]
    pub unsafe fn OnLoaded(self: *mut Self, groups: *const TArray<FString>, owned_apps: *const TArray<i32>) {}
}

const _: () = assert!(std::mem::size_of::<FTBLOnlineAccount>() == 0xb8);
