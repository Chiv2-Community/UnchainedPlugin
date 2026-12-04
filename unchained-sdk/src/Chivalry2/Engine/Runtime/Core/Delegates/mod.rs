//! UE single-cast delegates: [DelegateBase.h](https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Core/Public/Delegates/DelegateBase.h)
//! and [DelegateInstanceInterface.h](https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Core/Public/Delegates/DelegateInstanceInterface.h).
//! Vtable offsets are for the shipping Win64 build. A single C++ const-reference
//! argument is passed as a pointer; only the private dispatch layer erases its type.
use super::GMalloc;
use std::{ffi::c_void, marker::PhantomData};

#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
struct DelegateInstance {
    #[vtable(
        offset(0x10);
        GetBoundProgramCounterForTimerManager(self: *const Self) -> u64;
        offset(0x38);
        Destructor(self: *mut Self, deleting: u8) -> *mut Self;
        CreateCopy(self: *const Self, output: *mut FDelegateBase);
        offset(0x50);
        ExecuteIfSafe(self: *const Self, argument: *const c_void) -> bool;
    )]
    vtable: *const (),
}

/// Heap-backed FDelegateBase storage in the shipping build.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
#[derive(Default)]
struct FDelegateBase {
    instance: *mut DelegateInstance,
    allocation_units: i32,
    _padding: i32,
}

impl Drop for FDelegateBase {
    fn drop(&mut self) {
        if !self.instance.is_null() {
            unsafe {
                self.instance.Destructor(0);
                GMalloc.read().Free(self.instance.cast());
            }
        }
    }
}

/// Native unicast delegate with signature `void(const A&)`.
#[repr(transparent)]
pub struct TDelegateOneRef<A> {
    base: FDelegateBase,
    signature: PhantomData<fn(&A)>,
}

impl<A> TDelegateOneRef<A> {
    pub(crate) fn instance_ptr(&self) -> *const c_void {
        self.base.instance.cast()
    }

    /// # Safety
    /// Requires a live native delegate on a thread permitted by its binding.
    pub unsafe fn bound_program_counter(&self) -> Option<u64> {
        if self.base.instance.is_null() {
            return None;
        }
        Some(unsafe { self.base.instance.GetBoundProgramCounterForTimerManager() })
    }

    /// # Safety
    /// Requires a live native delegate. Drop the owned copy on the binding's thread.
    pub unsafe fn create_copy(&self) -> Option<Self> {
        if self.base.instance.is_null() {
            return None;
        }
        let mut base = FDelegateBase::default();
        unsafe { self.base.instance.CreateCopy(&mut base) };
        (!base.instance.is_null()).then_some(Self {
            base,
            signature: PhantomData,
        })
    }

    /// # Safety
    /// The delegate and argument must satisfy the native callback's lifetime,
    /// thread and type requirements for the duration of the call.
    pub unsafe fn execute_if_safe(&self, argument: *const A) -> bool {
        !self.base.instance.is_null() && unsafe { self.base.instance.ExecuteIfSafe(argument.cast()) }
    }
}
