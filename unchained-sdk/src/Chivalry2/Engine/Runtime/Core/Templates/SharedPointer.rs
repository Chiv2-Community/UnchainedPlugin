//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Core/Public/Templates/SharedPointer.h>.

use std::ffi::c_void;

#[unchained_macros_core::runtime_bindings]
pub type TSharedRefIHttpRequest = c_void; // TSharedRef<IHttpRequest, 0>

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct TSharedPtrIHttpRequest {
    object: *mut c_void,
    reference: *mut c_void,
}

impl TSharedPtrIHttpRequest {
    /// Empty return storage for `TSharedPtr<IHttpRequest, 0>`. The native caller
    /// owns the result and destroys it if populated.
    pub const fn empty() -> Self {
        Self {
            object: std::ptr::null_mut(),
            reference: std::ptr::null_mut(),
        }
    }

    /// Reimplemented because UE declares `TSharedPtr::IsValid` `FORCEINLINE`.
    #[inline(always)]
    pub fn IsValid(&self) -> bool {
        !self.object.is_null()
    }
}

const _: () = assert!(std::mem::size_of::<TSharedPtrIHttpRequest>() == 0x10);

use std::sync::atomic::{AtomicI32, Ordering};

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
pub struct ThreadSafeSharedPtr<T> {
    object: *const T,
    reference: *mut ReferenceControllerView,
}
impl<T> ThreadSafeSharedPtr<T> {
    /// Reimplemented because UE declares `TSharedPtr::Get` `FORCEINLINE` in `SharedPointer.h`.
    #[inline(always)]
    pub fn Get(&self) -> *const T {
        self.object
    }

    /// Reimplemented because UE declares `TSharedPtr::IsValid` `FORCEINLINE` in `SharedPointer.h`.
    #[inline(always)]
    pub fn IsValid(&self) -> bool {
        !self.object.is_null()
    }

    /// Receive a native shared-pointer result in empty storage and retain it only if bound.
    pub fn from_native_output(fill: impl FnOnce(&mut Self)) -> Option<Self> {
        let mut output = Self::default();
        fill(&mut output);
        output.IsValid().then_some(output)
    }
}
impl<T> Default for ThreadSafeSharedPtr<T> {
    fn default() -> Self {
        Self {
            object: std::ptr::null(),
            reference: std::ptr::null_mut(),
        }
    }
}
impl<T> Drop for ThreadSafeSharedPtr<T> {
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
