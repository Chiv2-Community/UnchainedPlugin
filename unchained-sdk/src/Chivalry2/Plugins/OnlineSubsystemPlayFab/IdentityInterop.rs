//! Native source unavailable: binary-recovered OnlineSubsystem identity ABI.
//! Integration aliases, not claims about private C++ class or header spelling.
//! Current Steam/EGS subsystem entry: 0x140a440e0.
use crate::Chivalry2::Engine::{FName, FString, FUniqueNetId};
use std::{
    ffi::c_void,
    sync::atomic::{AtomicI32, Ordering},
};
// UTF-16 units; native storage includes the terminator.
const AUTH_TOKEN_CONTENT_LIMIT: usize = 8 * 1024;
const AUTH_TOKEN_STORAGE_LIMIT: usize = AUTH_TOKEN_CONTENT_LIMIT + 1;

define_pattern_resolver!(PlayFabJoinInterop__GetSubsystem, [
    "48 89 5C 24 08 57 48 83 EC 20 65 48 8B 04 25 58 00 00 00 48 8B F9 8B 15 ?? ?? ?? ?? B9 78 00 00 00 48 8B 14 D0 8B 04 11 39 05 ?? ?? ?? ?? 7F 31"
]);

/// Rust namespace for recovered free/helper functions; never instantiated.
pub enum PlayFabJoinInterop {}
#[unchained_macros_core::runtime_bindings]
impl PlayFabJoinInterop {
    #[unchained_macros_core::bind_resolved_func(PlayFabJoinInterop__GetSubsystem)]
    pub unsafe fn GetSubsystem(name: *const FName) -> *const OnlineSubsystemView {}
}

pub(super) unsafe fn playfab_subsystem() -> Option<std::ptr::NonNull<OnlineSubsystemView>> {
    let name = unsafe { FName::new(&FString::from("PlayFab")) };
    std::ptr::NonNull::new(unsafe { PlayFabJoinInterop::GetSubsystem(&name) }.cast_mut())
}

// Sparse views of the UE OnlineSubsystem ABI, verified at native call sites.
#[rust_ctables::cpp_struct]
pub struct OnlineSubsystemView {
    #[vtable(
        offset(0x20);
        GetSessionInterface(self: *const Self, output: *mut OnlineSharedPtr) -> *mut OnlineSharedPtr;
        offset(0x80);
        GetIdentityInterface(self: *const Self, output: *mut OnlineSharedPtr) -> *mut OnlineSharedPtr;
    )]
    vtable: *const (),
}
#[rust_ctables::cpp_struct]
pub struct OnlineIdentityView {
    #[vtable(offset(0x100);
        CreateUniquePlayerId(self: *const Self, output: *mut OnlineSharedPtr, value: *const FString) -> *mut OnlineSharedPtr;
        offset(0x130);
        GetAuthToken(self: *const Self, output: *mut FString, local_user: i32) -> *mut FString;
    )]
    vtable: *const (),
}
#[rust_ctables::cpp_struct]
struct ReferenceControllerView {
    #[vtable(
        DestroyObject(self: *mut Self);
        Destructor(self: *mut Self, deleting: u8);
    )]
    vtable: *const (),
    strong: AtomicI32,
    weak: AtomicI32,
}

/// Owned native thread-safe TSharedPtr storage. Keep on the game thread.
#[repr(C)]
pub struct OnlineSharedPtr {
    pub object: *const c_void,
    reference: *mut ReferenceControllerView,
}
impl Default for OnlineSharedPtr {
    fn default() -> Self {
        Self {
            object: std::ptr::null(),
            reference: std::ptr::null_mut(),
        }
    }
}
impl Drop for OnlineSharedPtr {
    fn drop(&mut self) {
        if self.reference.is_null() {
            return;
        }
        unsafe {
            let reference = self.reference;
            if (*reference).strong.fetch_sub(1, Ordering::AcqRel) == 1 {
                reference.DestroyObject();
                if (*reference).weak.fetch_sub(1, Ordering::AcqRel) == 1 {
                    reference.Destructor(1);
                }
            }
        }
    }
}
/// Owned identity-interface handle, distinct from a unique-player-ID handle.
/// Rust ownership wrapper; not a declaration of native object layout.
pub struct OnlineIdentity(OnlineSharedPtr);

/// Owned unique-player-ID handle. Keep on the game thread.
pub struct OnlinePlayerId(OnlineSharedPtr);

impl OnlinePlayerId {
    pub fn as_shared_ptr(&self) -> &OnlineSharedPtr {
        &self.0
    }
}

impl OnlineIdentity {
    /// Get identity interface; callers must have initialized native bindings.
    pub unsafe fn playfab() -> Option<Self> {
        let subsystem = unsafe { playfab_subsystem() }?;
        let mut output = OnlineSharedPtr::default();
        unsafe {
            subsystem.as_ptr().GetIdentityInterface(&mut output);
        }
        (!output.object.is_null()).then_some(Self(output))
    }
    pub unsafe fn auth_token(&self) -> Option<String> {
        let mut text = FString::new();
        unsafe {
            self.0.object.cast::<OnlineIdentityView>().GetAuthToken(&mut text, 0);
        }
        text.copy_to_string_bounded(AUTH_TOKEN_STORAGE_LIMIT)
            .ok()
            .filter(|value| !value.is_empty())
    }
    /// Use the verified FString overload at +0x100 (not the byte-buffer overload).
    pub unsafe fn create_player_id(&self, value: &str) -> Option<OnlinePlayerId> {
        let mut output = OnlineSharedPtr::default();
        unsafe {
            self.0
                .object
                .cast::<OnlineIdentityView>()
                .CreateUniquePlayerId(&mut output, &FString::from(value));
        }
        let id = unsafe { output.object.cast::<FUniqueNetId>().as_ref() }?;
        if !unsafe { id.IsValid() } {
            return None;
        }
        let actual = unsafe { id.to_native_string() };
        (actual == value).then_some(OnlinePlayerId(output))
    }
}
