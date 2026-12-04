//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/CoreUObject/Public/UObject/WeakObjectPtr.h>.

use crate::Chivalry2::Engine::*;

use std::ops::Deref;

use std::sync::atomic::Ordering;

use crate::Chivalry2::Engine::Runtime::CoreUObject::UObject::UObjectArray::FUObjectArray;

#[unchained_macros_core::runtime_bindings]
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct FWeakObjectPtr {
    object_index: i32,
    object_serial_number: i32,
}

impl FWeakObjectPtr {
    /// Resolve a registered object which has not begun destruction.
    ///
    /// # Safety
    /// Call on the game thread with GC/destruction excluded for the borrow.
    /// This validates identity and flags; it neither owns nor pins the object.
    pub unsafe fn get_live<'a>(&self, object_array: &'a FUObjectArray) -> Option<&'a UObjectBase> {
        unsafe { self.get_live_ptr(object_array)?.as_ref() }
    }

    /// Resolve the original registry pointer for a native call.
    ///
    /// # Safety
    /// Call on the game thread with GC/destruction excluded through use.
    /// The caller must uphold the native call's type and aliasing requirements.
    pub unsafe fn get_live_ptr(&self, object_array: &FUObjectArray) -> Option<*mut UObjectBase> {
        let object = self.get_ptr(object_array)?;
        if !object_array.is_live(object) {
            return None;
        }
        let destroying = EObjectFlags::RF_BeginDestroyed | EObjectFlags::RF_FinishDestroyed;
        (!unsafe { (*object).object_flags.intersects(destroying) }).then_some(object.cast_mut())
    }

    pub fn new(object: &UObjectBase) -> Self {
        Self::new_from_index(object.internal_index)
    }
    pub fn new_from_index(index: i32) -> Self {
        Self {
            object_index: index,
            // serial allocation performs only atomic operations
            object_serial_number: unsafe { (&*GUObjectArray.read()).allocate_serial_number(index) },
        }
    }
    pub unsafe fn get<'a>(&self, object_array: &'a FUObjectArray) -> Option<&'a UObjectBase> {
        unsafe { self.get_ptr(object_array)?.as_ref() }
    }

    fn get_ptr(&self, object_array: &FUObjectArray) -> Option<*const UObjectBase> {
        let guard = object_array.objects();
        let objects = guard.deref();
        if self.object_index < 0 || self.object_index >= objects.num_elements {
            return None;
        }
        let item = objects.item(self.object_index);
        if item.serial_number.load(Ordering::Relaxed) != self.object_serial_number {
            return None;
        }
        (!item.object.is_null()).then_some(item.object)
    }
}
