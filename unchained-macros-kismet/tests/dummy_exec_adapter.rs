//! Exercise the SDK frame adapter with deterministic VM steps.
#![allow(non_snake_case)]
use std::ffi::c_void;
use unchained_macros_kismet::{observation::Inputs, schema::Parameter};

mod Chivalry2 {
    pub mod Engine {
        use std::ffi::c_void;
        pub struct UObject;
        #[derive(Default)]
        pub struct FLinearColor([f32; 4]);
        pub type FString = String;
        pub struct FText;
        impl FText {
            pub unsafe fn Destructor(_: *mut Self) {}
        }
        pub struct InvariantText;
        impl InvariantText {
            pub fn new(_: &str) -> Self {
                Self
            }
            pub fn into_raw(self) -> FText {
                FText
            }
        }
        pub struct Field {
            pub next: *const Field,
        }
        pub struct FFrame {
            pub code: *const u8,
            pub object: *mut UObject,
            pub property_chain_for_compiled_in: *const Field,
            pub steps: usize,
        }
        impl FFrame {
            pub unsafe fn Step(frame: *mut Self, _: *mut UObject, result: *mut c_void) {
                unsafe {
                    (*frame).code = (*frame).code.add(1);
                    Self::eval(frame, result);
                }
            }
            pub unsafe fn StepExplicitProperty(frame: *mut Self, result: *mut c_void, _: *const Field) {
                unsafe {
                    Self::eval(frame, result);
                }
            }
            unsafe fn eval(frame: *mut Self, result: *mut c_void) {
                unsafe {
                    match (*frame).steps {
                        0 => *result.cast::<u32>() = 256,
                        1 => (*result.cast::<String>()).push_str("evaluated once"),
                        _ => panic!("unexpected step"),
                    }
                    (*frame).steps += 1;
                }
            }
        }
    }
}
#[path = "../../unchained-sdk/src/blueprints/dummy_exec.rs"]
mod adapter;
use Chivalry2::Engine::{FFrame, Field};

unsafe fn check(inputs: Inputs<'_>) {
    assert_eq!(inputs.len(), 2);
    assert!(unsafe { inputs.get(0).unwrap().boolean() });
    assert_eq!(unsafe { inputs.get(1).unwrap().borrow::<String>() }, "evaluated once");
}

#[test]
fn both_paths_evaluate_once_and_mismatch_forwards_untouched() {
    let code = [0u8; 4];
    let last = Field { next: std::ptr::null() };
    let first = Field { next: &last };
    let ids = [&raw const first as usize, &raw const last as usize];
    let params = [
        Parameter {
            kind: "BoolProperty",
            size: 1,
        },
        Parameter {
            kind: "StrProperty",
            size: size_of::<String>(),
        },
    ];
    for bytecode in [true, false] {
        let mut frame = FFrame {
            object: std::ptr::null_mut(),
            code: if bytecode { code.as_ptr() } else { std::ptr::null() },
            property_chain_for_compiled_in: &first,
            steps: 0,
        };
        let raw = (&raw mut frame).cast::<c_void>();
        if !bytecode {
            assert!(!unsafe { adapter::dispatch_dummy_exec(raw, &params, &[ids[0], 0], check) });
            assert_eq!(frame.steps, 0);
            assert!(std::ptr::eq(frame.property_chain_for_compiled_in, &first));
        }
        assert!(unsafe { adapter::dispatch_dummy_exec(raw, &params, &ids, check) });
        assert_eq!(frame.steps, 2);
        if bytecode {
            assert_eq!(frame.code, code[3..].as_ptr());
        } else {
            assert!(frame.property_chain_for_compiled_in.is_null());
        }
    }
}
