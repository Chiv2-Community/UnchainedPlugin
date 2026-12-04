//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Engine/Classes/Engine/EngineBaseTypes.h>.
#![allow(non_camel_case_types)]
use crate::Chivalry2::Engine::{FString, TArray};

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub enum ENetMode {
    STANDALONE,
    DEDICATED_SERVER,
    LISTEN_SERVER,
    CLIENT,
    MAX,
}

define_pattern_resolver!(FURL__FURL, [
    "48 89 5C 24 10 48 89 4C 24 08 55 56 57 41 54 41 55 41 56 41 57 48 8D 6C 24 E0 48 81 EC 20 01 00 00 33 C0 45 8B F1 89 45 78 49 8B D8 48 89 01 4C 8B FA"
]);
define_pattern_resolver!(FURL__AddOption, [
    "48 89 5C 24 18 48 89 6C 24 20 56 57 41 57 48 83 EC 20 48 8B FA 4C 89 74 24 48 4C 8B F1 BA 3D 00 00 00 48 8B CF"
]);
define_pattern_resolver!(
    FURL__ToString,
    ["40 53 57 41 57 48 83 EC 30 45 33 FF 48 89 6C 24 50 4C 89 3A 48 8B FA 4C 89 7A 08 41 0F B6 E8"]
);
define_pattern_resolver!(FURL__GetOption, [
    "41 54 41 56 41 57 48 83 EC 20 4D 8B E0 4C 8B FA 4C 8B F1 48 C7 C0 FF FF FF FF 66 0F 1F 44 00 00 48 FF C0 66 83 3C 42 00 75 F6"
]);

#[unchained_macros_core::runtime_bindings]
#[repr(u32)]
#[derive(Clone, Copy)]
pub enum ETravelType {
    TRAVEL_Absolute = 0,
    TRAVEL_Partial = 1,
    TRAVEL_Relative = 2,
    TRAVEL_MAX = 3,
}

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct FURL {
    pub protocol: FString,
    pub host: FString,
    pub port: i32,
    pub valid: i32,
    pub map: FString,
    pub redirect_url: FString,
    pub op: TArray<FString>,
    pub portal: FString,
}

#[cfg(feature = "server_registration")]
#[unchained_macros_core::runtime_bindings]
impl FURL {
    /// # Safety
    /// Live URL and readable terminated key. Returns borrowed option storage,
    /// or `default` when absent. No ownership is transferred; game-thread only.
    #[unchained_macros_core::bind_resolved_func(FURL__GetOption)]
    pub unsafe fn GetOption(self: *const Self, key: *const u16, default: *const u16) -> *const u16 {}

    /// # Safety
    /// `self` is uninitialized writable FURL storage. Text is terminated and
    /// readable; non-absolute travel requires a live base. Game-thread only.
    #[unchained_macros_core::bind_resolved_func(FURL__FURL)]
    pub unsafe fn FURL(self: *mut Self, base: *const Self, text: *const u16, travel_type: ETravelType) -> *mut Self {}

    /// Replaces an existing case-insensitive option. It does not reject duplicates.
    /// # Safety
    /// Live exclusively borrowed URL and readable terminated option text.
    #[unchained_macros_core::bind_resolved_func(FURL__AddOption)]
    pub unsafe fn AddOption(self: *mut Self, option: *const u16) {}

    /// # Safety
    /// Live URL and uninitialized writable FString result storage.
    #[unchained_macros_core::bind_resolved_func(FURL__ToString)]
    pub unsafe fn ToString(self: *const Self, result: *mut FString, fully_qualified: bool) -> *mut FString {}
}

#[cfg(feature = "server_registration")]
impl FURL {
    /// Parse absolute text using engine defaults, with no inherited base options.
    /// # Safety
    /// Native bindings and engine URL configuration must be ready; game-thread only.
    pub unsafe fn from_text(text: &FString) -> Self {
        unsafe { Self::resolve(std::ptr::null(), text, ETravelType::TRAVEL_Absolute) }
    }

    /// # Safety
    /// The native constructor's contract applies. The base is borrowed for this call.
    pub unsafe fn resolve(base: *const Self, text: &FString, travel_type: ETravelType) -> Self {
        let mut output = std::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            output.as_mut_ptr().FURL(base, text.as_ptr(), travel_type);
            output.assume_init()
        }
    }

    /// # Safety
    /// The native ToString contract applies. Returned storage is owned by Rust.
    pub unsafe fn to_native_string(&self) -> FString {
        let mut output = std::mem::MaybeUninit::<FString>::uninit();
        unsafe {
            (self as *const Self).ToString(output.as_mut_ptr(), false);
            output.assume_init()
        }
    }
}
