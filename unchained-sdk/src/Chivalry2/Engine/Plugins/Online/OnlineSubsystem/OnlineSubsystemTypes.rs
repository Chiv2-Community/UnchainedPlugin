//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Plugins/Online/OnlineSubsystem/Source/Public/OnlineSubsystemTypes.h>.

/// Native `EOnlineSessionState::Type`.
#[unchained_macros_core::runtime_bindings]
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EOnlineSessionState {
    NoSession = 0,
    Creating = 1,
    Pending = 2,
    Starting = 3,
    InProgress = 4,
    Ending = 5,
    Ended = 6,
    Destroying = 7,
}
