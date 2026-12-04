//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Plugins/Online/OnlineSubsystem/Source/Public/Interfaces/OnlineSessionInterface.h>.
use super::super::OnlineSessionSettings::FNamedOnlineSession;
use crate::Chivalry2::Engine::FName;

#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
pub struct IOnlineSession {
    #[vtable(offset(0x30);
        GetNamedSession(self: *const Self, name: FName) -> *const FNamedOnlineSession;
    )]
    vtable: *const (),
}
