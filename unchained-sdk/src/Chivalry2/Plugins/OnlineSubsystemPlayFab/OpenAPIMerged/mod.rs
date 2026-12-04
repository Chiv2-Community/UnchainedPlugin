//! Native sources: TBL/Plugins/OnlineSubsystemPlayFab/Source/OpenAPIMerged.
//! Torn Banner's TBIO client is a distinct build module packaged inside the PlayFab plugin.

pub mod OpenAPIClientApi;

#[cfg(feature = "server_registration")]
pub mod OpenAPIClientApiOperations;
