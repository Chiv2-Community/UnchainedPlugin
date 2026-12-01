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
        let object = unsafe { self.get(object_array) }?;
        (object_array.is_live(object)
            && !object
                .object_flags
                .intersects(EObjectFlags::RF_BeginDestroyed | EObjectFlags::RF_FinishDestroyed))
        .then_some(object)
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
        let guard = object_array.objects();
        let objects = guard.deref();
        if self.object_index < 0 || self.object_index >= objects.num_elements {
            return None;
        }
        let item = objects.item(self.object_index);
        if item.serial_number.load(Ordering::Relaxed) != self.object_serial_number {
            return None;
        }
        item.object.as_ref()
    }
}
