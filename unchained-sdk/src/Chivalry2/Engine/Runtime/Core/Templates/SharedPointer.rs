//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Core/Public/Templates/SharedPointer.h>.

use std::ffi::c_void;

#[unchained_macros_core::runtime_bindings]
pub type TSharedRefIHttpRequest = c_void; // TSharedRef<IHttpRequest, 0>

#[unchained_macros_core::runtime_bindings]
pub type TSharedPtrIHttpRequest = c_void; // TSharedPtr<IHttpRequest, 0>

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
    pub object: *const T,
    reference: *mut ReferenceControllerView,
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
