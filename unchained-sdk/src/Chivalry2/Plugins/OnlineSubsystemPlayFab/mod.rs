//! Native sources: TBL/Plugins/OnlineSubsystemPlayFab/Source.

#[cfg(feature = "server_registration")]
pub mod IdentityInterop;
#[cfg(feature = "server_registration")]
pub mod JoinTicketInterop;
pub mod OnlineAuthInterfacePlayFab;
pub mod OnlineSessionInterfacePlayFab;
#[cfg(feature = "server_registration")]
pub mod OnlineSubsystemPlayFabTypes;
pub mod OpenAPIMerged;
pub mod PlayFabCpp;
