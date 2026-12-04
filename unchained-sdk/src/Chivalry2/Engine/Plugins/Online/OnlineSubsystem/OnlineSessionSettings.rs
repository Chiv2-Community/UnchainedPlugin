//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Plugins/Online/OnlineSubsystem/Source/Public/OnlineSessionSettings.h>.
use super::OnlineSubsystemTypes::EOnlineSessionState;

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct FNamedOnlineSession {
    _prefix: [u8; 0xe8],
    pub info: *const std::ffi::c_void,
    _details: [u8; 0x58],
    pub state: EOnlineSessionState,
}
