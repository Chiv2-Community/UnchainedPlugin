//! Observation of the real exec thunk. No frame or argument expression is replayed.

use std::{ffi::c_void, marker::PhantomData, ptr::NonNull, rc::Rc};

/// A verified, non-ref/out parameter's completed VM result slot.
///
/// The slot belongs to the frame adapter. It may only be borrowed
/// during the entry callback; the thunk destroys its temporaries on return.
#[derive(Clone, Copy)]

pub struct Argument<'a> {
    pointer: NonNull<c_void>,
    _borrow: PhantomData<&'a c_void>,
    _game_thread: PhantomData<Rc<()>>,
}

impl Argument<'_> {
    /// # Safety
    /// `T` must match the validated VM slot layout. Do not move from the slot,
    /// retain the borrow, mutate native storage, or release native ownership.
    pub unsafe fn borrow<T>(&self) -> &T {
        assert!(
            self.pointer.as_ptr().cast::<T>().is_aligned(),
            "Misaligned VM argument slot"
        );

        unsafe { &*self.pointer.as_ptr().cast::<T>() }
    }

    /// VM bool arguments occupy a 32-bit slot, unlike native bool returns.
    ///
    /// # Safety
    /// The validated parameter must be a VM boolean.
    pub unsafe fn boolean(&self) -> bool {
        assert!(
            self.pointer.as_ptr().cast::<u32>().is_aligned(),
            "Misaligned VM bool32 slot"
        );

        unsafe { self.pointer.as_ptr().cast::<u32>().read() != 0 }
    }
}

/// Callback-scoped read-only access to argument slots.
pub struct Inputs<'a> {
    slots: &'a [NonNull<c_void>],
    _game_thread: PhantomData<Rc<()>>,
}

impl Inputs<'_> {
    /// # Safety
    /// Each pointer must reference a live, initialized VM slot of the declared
    /// argument type (u32 for bool) throughout the callback.
    pub unsafe fn from_slots(slots: &[NonNull<c_void>]) -> Inputs<'_> {
        Inputs {
            slots,
            _game_thread: PhantomData,
        }
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<Argument<'_>> {
        self.slots.get(index).copied().map(|pointer| Argument {
            pointer,
            _borrow: PhantomData,
            _game_thread: PhantomData,
        })
    }
}

/// One entry callback; fan-out is deliberately not implemented by this backend.
pub type EntryCallback = for<'a> unsafe fn(Inputs<'a>);
