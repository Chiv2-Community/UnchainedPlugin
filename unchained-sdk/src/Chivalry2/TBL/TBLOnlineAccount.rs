//! Native owner: FTBLOnlineAccount (presumed TBL online account implementation).
use crate::Chivalry2::Engine::{APlayerState, FString, TArray};

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct FTBLOnlineAccount {
    _start: [u8; 0x60],
    pub access_groups: TArray<FString>,
    _before_player: [u8; 0x30],
    pub player_state: *mut APlayerState,
    _end: [u8; 0x10],
}

const _: () = assert!(std::mem::size_of::<FTBLOnlineAccount>() == 0xb8);
