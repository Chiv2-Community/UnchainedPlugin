//! Entry-only observation leaves original result storage and ownership untouched.

#[path = "fixtures/exec_observation.rs"]
mod fixture;
use fixture::{static_function, OBSERVATION_ENVIRONMENT};

pub type BindingSelector = ();
use std::{
    ffi::c_void,
    mem::{size_of, MaybeUninit},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

use unchained_macros_core::{initialize_selected_bindings, Callback::Entry, FunctionBinding};
use unchained_macros_kismet::schema::*;
use unchained_macros_kismet::{
    kismet_runtime_bindings, FunctionMetadata, KismetContext, KismetExecResolver, LiveThunkAddress, Reflection,
};

static STRING_DROPS: AtomicUsize = AtomicUsize::new(0);

static TEXT_DROPS: AtomicUsize = AtomicUsize::new(0);

static STRING_ENTRIES: AtomicUsize = AtomicUsize::new(0);

static NULL_ORIGINALS: AtomicUsize = AtomicUsize::new(0);

static TEXT_ENTRIES: AtomicUsize = AtomicUsize::new(0);
static COLOR_ENTRIES: AtomicUsize = AtomicUsize::new(0);

struct FString(String);

impl Drop for FString {
    fn drop(&mut self) {
        STRING_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

struct FText(Arc<()>);

impl Drop for FText {
    fn drop(&mut self) {
        TEXT_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

#[repr(C)]
struct FLinearColor {
    red: f32,
    green: f32,
    blue: f32,
    alpha: f32,
}

struct Library;

include!("fixtures/exec_access.rs");

#[kismet_runtime_bindings("/Script/Fixture.Results")]

impl Library {
    exec_access!(
        __UNCHAINED_EXEC_Library_StringResult_BINDING,
        __UNCHAINED_EXEC_Library_StringResult_dispatch
    );

    exec_access!(
        __UNCHAINED_EXEC_Library_TextResult_BINDING,
        __UNCHAINED_EXEC_Library_TextResult_dispatch
    );

    exec_access!(
        __UNCHAINED_EXEC_Library_ColorResult_BINDING,
        __UNCHAINED_EXEC_Library_ColorResult_dispatch
    );

    #[dummy]
    unsafe fn StringResult() -> FString {}

    #[dummy]
    unsafe fn TextResult() -> FText {}

    #[dummy]
    unsafe fn ColorResult() -> FLinearColor {}
}

#[unchained_macros_core::bind_func_entry_listener(Library::StringResult)]
unsafe fn string_result() {
    assert_eq!(STRING_DROPS.load(Ordering::SeqCst), 0);

    STRING_ENTRIES.fetch_add(1, Ordering::SeqCst);
}

#[unchained_macros_core::bind_func_entry_listener(Library::TextResult)]
unsafe fn text_result() {
    assert_eq!(TEXT_DROPS.load(Ordering::SeqCst), 0);

    TEXT_ENTRIES.fetch_add(1, Ordering::SeqCst);
}

#[unchained_macros_core::bind_func_entry_listener(Library::ColorResult)]
unsafe fn color_result() {
    COLOR_ENTRIES.fetch_add(1, Ordering::SeqCst);
}

unsafe extern "system" fn string_original(_: *mut c_void, _: *mut c_void, result: *mut c_void) {
    if result.is_null() {
        NULL_ORIGINALS.fetch_add(1, Ordering::SeqCst);
        return;
    }
    unsafe {
        result.cast::<FString>().write(FString("caller-owned".into()));
    }
}

unsafe extern "system" fn text_original(_: *mut c_void, _: *mut c_void, result: *mut c_void) {
    unsafe {
        result.cast::<FText>().write(FText(Arc::new(())));
    }
}

unsafe extern "system" fn color_original(_: *mut c_void, _: *mut c_void, result: *mut c_void) {
    unsafe {
        result.cast::<FLinearColor>().write_unaligned(FLinearColor {
            red: 1.0,
            green: 0.5,
            blue: 0.25,
            alpha: 1.0,
        });
    }
}

struct Fixture;

fn native(member: &str) -> (usize, PropertyKind, usize) {
    match member {
        "StringResult" => (
            string_original as *const () as usize,
            PropertyKind::String,
            size_of::<FString>(),
        ),
        "TextResult" => (
            text_original as *const () as usize,
            PropertyKind::Text,
            size_of::<FText>(),
        ),
        "ColorResult" => (
            color_original as *const () as usize,
            PropertyKind::Struct("LinearColor".into()),
            size_of::<FLinearColor>(),
        ),
        _ => unreachable!(),
    }
}

unsafe impl Reflection for Fixture {
    unsafe fn find_function(&self, _: &str, member: &str) -> Result<FunctionMetadata, String> {
        Ok(static_function(LiveThunkAddress(native(member).0), 1, 0))
    }

    unsafe fn find_exec_schema(&self, owner: &str, member: &str) -> Result<(FunctionMetadata, FunctionSchema), String> {
        let (identity, kind, size) = native(member);

        Ok((
            unsafe { self.find_function(owner, member)? },
            FunctionSchema {
                function_identity: identity,

                parameters: vec![PropertyMetadata {
                    identity,
                    kind,
                    size,
                    array_dim: 1,
                    flags: PARM | RETURN_PARM,
                    offset: 0,
                }],
            },
        ))
    }
}

fn initialize(binding: &'static FunctionBinding<KismetExecResolver>) {
    let context = unsafe { KismetContext::new(Fixture, OBSERVATION_ENVIRONMENT) };
    unsafe { initialize_selected_bindings(&context, [binding]) }.unwrap();
}

#[test]
fn string_result_forwards_null_and_leaves_cleanup_to_the_caller() {
    initialize(Library::__UNCHAINED_EXEC_Library_StringResult_BINDING);
    let dispatch = Library::__UNCHAINED_EXEC_Library_StringResult_dispatch;
    let mut storage = MaybeUninit::<FString>::uninit();
    unsafe {
        Library::__UNCHAINED_TARGET_StringResult
            .entry
            .register(Entry(string_result))
            .unwrap();
        dispatch(std::ptr::null_mut(), std::ptr::dangling_mut(), std::ptr::null_mut());
        assert_eq!(NULL_ORIGINALS.load(Ordering::SeqCst), 1);
        assert_eq!(STRING_ENTRIES.load(Ordering::SeqCst), 1);
        dispatch(
            std::ptr::null_mut(),
            std::ptr::dangling_mut(),
            storage.as_mut_ptr().cast(),
        );
        let string = storage.assume_init();
        assert_eq!(string.0, "caller-owned");
        assert_eq!(STRING_ENTRIES.load(Ordering::SeqCst), 2);
        assert_eq!(STRING_DROPS.load(Ordering::SeqCst), 0);
    }
    assert_eq!(STRING_DROPS.load(Ordering::SeqCst), 1);
}

#[test]
fn text_result_is_neither_retained_nor_dropped_by_observation() {
    initialize(Library::__UNCHAINED_EXEC_Library_TextResult_BINDING);
    let mut storage = MaybeUninit::<FText>::uninit();
    unsafe {
        Library::__UNCHAINED_TARGET_TextResult
            .entry
            .register(Entry(text_result))
            .unwrap();
        (Library::__UNCHAINED_EXEC_Library_TextResult_dispatch)(
            std::ptr::null_mut(),
            std::ptr::dangling_mut(),
            storage.as_mut_ptr().cast(),
        );
        let text = storage.assume_init();
        assert_eq!(Arc::strong_count(&text.0), 1);
        assert_eq!(TEXT_ENTRIES.load(Ordering::SeqCst), 1);
        assert_eq!(TEXT_DROPS.load(Ordering::SeqCst), 0);
    }
    assert_eq!(TEXT_DROPS.load(Ordering::SeqCst), 1);
}

#[test]
fn color_result_is_forwarded_with_aligned_or_misaligned_storage() {
    #[repr(align(16))]
    struct Buffer([u8; size_of::<FLinearColor>() + 1]);

    initialize(Library::__UNCHAINED_EXEC_Library_ColorResult_BINDING);
    unsafe {
        Library::__UNCHAINED_TARGET_ColorResult
            .entry
            .register(Entry(color_result))
    }
    .unwrap();
    for offset in [0, 1] {
        let mut buffer = Buffer([0; size_of::<FLinearColor>() + 1]);
        unsafe {
            let result = buffer.0.as_mut_ptr().add(offset).cast::<FLinearColor>();
            (Library::__UNCHAINED_EXEC_Library_ColorResult_dispatch)(
                std::ptr::null_mut(),
                std::ptr::dangling_mut(),
                result.cast(),
            );
            let color = result.read_unaligned();
            assert_eq!((color.red, color.green, color.blue, color.alpha), (1.0, 0.5, 0.25, 1.0));
        }
    }
    assert_eq!(COLOR_ENTRIES.load(Ordering::SeqCst), 2);
}
