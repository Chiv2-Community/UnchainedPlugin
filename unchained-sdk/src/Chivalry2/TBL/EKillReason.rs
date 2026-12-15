//! Native source: <https://github.com/Chiv2-Community/ArgonSDK/blob/main/Source/TBL/Public/EKillReason.h>.
//! The original native header owner is unresolved; retain this location pending evidence.

#![allow(non_snake_case)]
use strum::{Display, FromRepr, IntoStaticStr};

#[unchained_macros_core::runtime_bindings]
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, FromRepr, IntoStaticStr)]
pub enum EKillReason {
    Damage = 0,
    FallDamage = 1,
    Suicide = 2,
    TapOut = 3,
    OutOfCombat = 4,
    FellOutOfWorld = 5,
    Disconnect = 6,
    ForwardSpawn = 7,
    SwitchedTeams = 8,
    Spectator = 9,
}

impl EKillReason {
    pub fn as_str(&self) -> &'static str {
        (*self).into()
    }
}

impl TryFrom<u8> for EKillReason {
    type Error = ();

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_repr(value).ok_or(())
    }
}
