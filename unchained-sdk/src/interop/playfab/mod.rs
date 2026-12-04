pub mod identity;
pub mod session;

use crate::Chivalry2::Engine::{FName, FString, Plugins::Online::OnlineSubsystem::IOnlineSubsystem};

unsafe fn playfab_subsystem() -> Option<std::ptr::NonNull<IOnlineSubsystem>> {
    let name = unsafe { FName::new(&FString::from("PlayFab")) };
    std::ptr::NonNull::new(unsafe { IOnlineSubsystem::Get(&name) }.cast_mut())
}
