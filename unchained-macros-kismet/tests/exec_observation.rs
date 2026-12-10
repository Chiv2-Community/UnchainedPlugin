#[path = "fixtures/exec_observation.rs"]
mod fixture;
use fixture::{observation_context, static_function};

pub type BindingSelector = ();
use unchained_macros_core::{initialize_selected_bindings, resolver_inventory_for, AddressResolver};
use unchained_macros_kismet::schema::*;
use unchained_macros_kismet::{kismet_runtime_bindings, LiveThunkAddress};

struct Library;

struct FString;

struct UObject;

include!("fixtures/exec_access.rs");

#[kismet_runtime_bindings("/Script/Fixture.Library")]

impl Library {
    #[dummy]
    pub unsafe fn PrintWarning(message: &FString) {}

    #[dummy]
    pub unsafe fn Predicate(context: *mut UObject, flag: std::primitive::bool) -> bool {}

    #[dummy]
    pub unsafe fn NoArgs() {}

    exec_access!(
        __UNCHAINED_EXEC_Library_NoArgs_BINDING,
        __UNCHAINED_EXEC_Library_NoArgs_dispatch
    );
}

#[unchained_macros_core::bind_func_entry_listener(Library::PrintWarning)]
unsafe fn warning(_message: &FString) {}

#[unchained_macros_core::bind_func_entry_listener(Library::Predicate)]
unsafe fn predicate(_context: &*mut UObject, _flag: &bool) {}

#[test]
fn exec_resolution_can_retry_after_an_ambiguous_wrapper() {
    let resolver = resolver_inventory_for::<unchained_macros_kismet::KismetExecResolver>()
        .find(|resolver| resolver.name == "Library__PrintWarning__exec")
        .expect("PrintWarning must register an exec resolver");
    let context = unsafe { observation_context(|_, _| Err("Shared exec wrappers".into())) };
    assert!(unsafe { resolver.implementation.resolve(&context) }
        .unwrap_err()
        .contains("Shared exec wrappers"));
    let context = unsafe {
        observation_context(|owner, member| {
            assert_eq!((owner, member), ("/Script/Fixture.Library", "PrintWarning"));
            Ok((
                static_function(LiveThunkAddress(123), 1, u16::MAX),
                FunctionSchema {
                    function_identity: 42,

                    parameters: vec![PropertyMetadata {
                        identity: 99,
                        kind: PropertyKind::String,
                        size: std::mem::size_of::<FString>(),
                        array_dim: 1,
                        flags: PARM | CONST_PARM,
                        offset: 0,
                    }],
                },
            ))
        })
    };
    assert_eq!(unsafe { resolver.implementation.resolve(&context) }.unwrap().get(), 123);
}

thread_local! {
    static NOARGS_ORIGINALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static NOARGS_ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

unsafe fn invoke_noargs() {
    unsafe {
        (Library::__UNCHAINED_EXEC_Library_NoArgs_dispatch)(
            std::ptr::null_mut(),
            std::ptr::dangling_mut(),
            std::ptr::null_mut(),
        );
    }
}

unsafe fn noargs_reentrant_entry() {
    let first = NOARGS_ENTRIES.with(|count| {
        count.set(count.get() + 1);
        count.get() == 1
    });

    if first {
        unsafe {
            invoke_noargs();
        }
    }
}

unsafe extern "system" fn noargs_original(
    _: *mut std::ffi::c_void,
    _: *mut std::ffi::c_void,
    result: *mut std::ffi::c_void,
) {
    assert!(
        result.is_null(),
        "Original receives untouched native void result storage"
    );

    NOARGS_ORIGINALS.with(|count| count.set(count.get() + 1));
}

#[test]
fn noargs_entry_observes_bounded_callback_reentry() {
    let context = unsafe {
        observation_context(|_, _| {
            Ok((
                static_function(LiveThunkAddress(noargs_original as *const () as usize), 0, u16::MAX),
                FunctionSchema {
                    function_identity: 43,
                    parameters: vec![],
                },
            ))
        })
    };

    unsafe { initialize_selected_bindings(&context, [Library::__UNCHAINED_EXEC_Library_NoArgs_BINDING]) }.unwrap();

    unsafe {
        Library::__UNCHAINED_TARGET_NoArgs
            .entry
            .register(unchained_macros_core::Callback::Entry(noargs_reentrant_entry))
    }
    .unwrap();

    unsafe {
        invoke_noargs();
    }

    NOARGS_ENTRIES.with(|count| assert_eq!(count.get(), 2));

    NOARGS_ORIGINALS.with(|count| assert_eq!(count.get(), 2));

    std::thread::spawn(|| {
        unsafe {
            invoke_noargs();
        }

        NOARGS_ORIGINALS.with(|count| assert_eq!(count.get(), 1));

        NOARGS_ENTRIES.with(|count| assert_eq!(count.get(), 0));
    })
    .join()
    .unwrap();
}
