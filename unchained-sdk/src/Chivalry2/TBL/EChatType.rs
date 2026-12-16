//! Native source: <https://github.com/Chiv2-Community/ArgonSDK/blob/main/Source/TBL/Public/EChatType.h>.

#![allow(non_snake_case)]
use std::str::FromStr;
use strum::{Display, FromRepr, IntoStaticStr};

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, FromRepr, IntoStaticStr)]
#[allow(clippy::upper_case_acronyms)]
pub enum EChatType {
    AllSay,
    TeamSay,
    Whisper,
    Admin,
    Objective,
    System,
    ServerSay,
    Debug,
    CrosshairMsg,
    Backend,
    Party,
    Spectator,
    ClosedCaption,
    ClosedCaptionMason,
    ClosedCaptionAgatha,
    MAX,
}

impl EChatType {
    /// Playable channels, excluding the native MAX sentinel.
    pub const ALL: [EChatType; 15] = [
        Self::AllSay,
        Self::TeamSay,
        Self::Whisper,
        Self::Admin,
        Self::Objective,
        Self::System,
        Self::ServerSay,
        Self::Debug,
        Self::CrosshairMsg,
        Self::Backend,
        Self::Party,
        Self::Spectator,
        Self::ClosedCaption,
        Self::ClosedCaptionMason,
        Self::ClosedCaptionAgatha,
    ];

    pub fn as_str(&self) -> &'static str {
        (*self).into()
    }
}

impl FromStr for EChatType {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .chain([Self::MAX])
            .find(|channel| channel.as_str() == s)
            .ok_or(())
    }
}

impl TryFrom<u8> for EChatType {
    type Error = ();

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_repr(value.into()).ok_or(())
    }
}
