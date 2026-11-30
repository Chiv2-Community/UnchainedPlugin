//! Evaluate a verified void dummy wrapper from its reflected signature.
use crate::Chivalry2::Engine::{FFrame, FLinearColor, FString, FText, InvariantText, UObject};

// Check the entire compiled-in chain before consuming anything. Returning
// false hands an untouched frame to the original wrapper.
unsafe fn accepts(frame: *mut FFrame, properties: &[usize], count: usize) -> bool {
    if frame.is_null() || properties.len() != count {
        return false;
    }
    unsafe {
        if !(*frame).code.is_null() {
            return true;
        }
        let mut field = (*frame).property_chain_for_compiled_in;
        for &property in properties {
            if field.is_null() || field as usize != property {
                return false;
            }
            field = (*field).next;
        }
    }
    true
}

// Use raw frame access: evaluating an expression can recursively enter the VM.
unsafe fn step(frame: *mut FFrame, result: *mut std::ffi::c_void) {
    unsafe {
        if (*frame).code.is_null() {
            let field = (*frame).property_chain_for_compiled_in;
            (*frame).property_chain_for_compiled_in = (*field).next;
            FFrame::StepExplicitProperty(frame, result, field.cast());
        } else {
            FFrame::Step(frame, (*frame).object, result);
        }
    }
}

unsafe fn finish(frame: *mut FFrame) {
    unsafe {
        if !(*frame).code.is_null() {
            (*frame).code = (*frame).code.byte_add(1);
        }
    }
}

// Step assigns into a live native FText. No by-value body call means no
// second reference is created; destroy exactly the one owned by this slot.
#[repr(transparent)]
struct TextSlot(FText);
impl Drop for TextSlot {
    fn drop(&mut self) {
        unsafe { FText::Destructor(&raw mut self.0) }
    }
}

use std::{ffi::c_void, ptr::NonNull};
use unchained_macros_kismet::{
    observation::{EntryCallback, Inputs},
    schema::Parameter,
};

enum Slot {
    Bool(u32),
    Byte(u8),
    Int(i32),
    Float(f32),
    Object(*mut UObject),
    String(FString),
    Text(TextSlot),
    Color(FLinearColor),
}

impl Slot {
    fn storage(&mut self) -> NonNull<c_void> {
        match self {
            Self::Bool(x) => NonNull::from(x).cast(),
            Self::Byte(x) => NonNull::from(x).cast(),
            Self::Int(x) => NonNull::from(x).cast(),
            Self::Float(x) => NonNull::from(x).cast(),
            Self::Object(x) => NonNull::from(x).cast(),
            Self::String(x) => NonNull::from(x).cast(),
            Self::Text(x) => NonNull::from(&mut x.0).cast(),
            Self::Color(x) => NonNull::from(x).cast(),
        }
    }
}

/// The dispatcher forwards mismatches before consuming anything. Owned slots live
/// until the listener returns. No synthetic by-value native call is needed.
/// # Safety
/// `frame` must be the live exec frame for the validated declaration. Only void
/// wrappers verified to have no behavior beyond argument handling may be consumed.
pub(crate) unsafe fn dispatch_dummy_exec(
    frame: *mut c_void,
    parameters: &[Parameter],
    properties: &[usize],
    entry: EntryCallback,
) -> bool {
    let frame = frame.cast::<FFrame>();
    if !unsafe { accepts(frame, properties, parameters.len()) } {
        return false;
    }
    let mut slots = Vec::with_capacity(parameters.len());
    for parameter in parameters {
        let slot = match parameter.kind {
            "BoolProperty" => Slot::Bool(0),
            "ByteProperty" => Slot::Byte(0),
            "IntProperty" => Slot::Int(0),
            "FloatProperty" => Slot::Float(0.),
            "ObjectProperty" => Slot::Object(std::ptr::null_mut()),
            "StrProperty" => Slot::String(FString::new()),
            "TextProperty" => Slot::Text(TextSlot(InvariantText::new("").into_raw())),
            "StructProperty:LinearColor" => Slot::Color(FLinearColor::default()),
            _ => return false,
        };
        slots.push(slot);
    }
    let pointers: Vec<_> = slots.iter_mut().map(Slot::storage).collect();
    for slot in &pointers {
        unsafe { step(frame, slot.as_ptr()) };
    }
    unsafe {
        finish(frame);
        entry(Inputs::from_slots(&pointers));
    }
    true
}
