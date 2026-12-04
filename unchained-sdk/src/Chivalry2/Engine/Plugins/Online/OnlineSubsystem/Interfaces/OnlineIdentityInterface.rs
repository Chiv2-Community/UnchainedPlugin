//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Plugins/Online/OnlineSubsystem/Source/Public/Interfaces/OnlineIdentityInterface.h>.
use crate::Chivalry2::Engine::{FString, ThreadSafeSharedPtr};

#[rust_ctables::cpp_struct]
pub struct IOnlineIdentity {
    #[vtable(offset(0x100);
        CreateUniquePlayerId(self: *const Self, output: *mut ThreadSafeSharedPtr, value: *const FString) -> *mut ThreadSafeSharedPtr;
        offset(0x130);
        GetAuthToken(self: *const Self, output: *mut FString, local_user: i32) -> *mut FString;
    )]
    vtable: *const (),
}
