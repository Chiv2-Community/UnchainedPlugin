pub type BindingSelector = ();
use unchained_macros_core::AddressResolver;
use unchained_macros_kismet::schema::*;
use unchained_macros_kismet::{
    kismet_runtime_bindings, ExecEnvironment, FunctionMetadata, KismetContext, LiveThunkAddress, Reflection,
};

struct Library;

struct FString;

struct FText;

struct UObject;

include!("fixtures/exec_access.rs");

#[kismet_runtime_bindings("/Script/Fixture.Library")]

impl Library {
    #[dummy]
    pub unsafe fn PrintWarning(message: &FString) {}

    #[dummy]
    pub unsafe fn PrintText(message: &FText) {}

    #[dummy]
    pub unsafe fn Predicate(context: *mut UObject, flag: std::primitive::bool) -> bool {}

    #[dummy]
    pub unsafe fn NoArgs() {}

    exec_access!(
        __UNCHAINED_EXEC_Library_Predicate_RESOLVER,
        __UNCHAINED_EXEC_Library_Predicate_BINDING,
        __UNCHAINED_EXEC_Library_Predicate_dispatch
    );

    exec_access!(
        __UNCHAINED_EXEC_Library_NoArgs_RESOLVER,
        __UNCHAINED_EXEC_Library_NoArgs_BINDING,
        __UNCHAINED_EXEC_Library_NoArgs_dispatch
    );
}

#[unchained_macros_core::bind_func_entry_listener(Library::PrintWarning)]
unsafe fn warning(_message: &FString) {}

#[unchained_macros_core::bind_func_entry_listener(Library::Predicate)]
unsafe fn predicate(_context: &*mut UObject, _flag: &bool) {}

struct Fixture {
    shared: bool,
}

unsafe impl Reflection for Fixture {
    unsafe fn find_function(&self, _: &str, _: &str) -> Result<FunctionMetadata, String> {
        Ok(FunctionMetadata {
            is_native: true,
            is_static: true,
            network: unchained_macros_kismet::NetworkRole::Local,
            exec_thunk: LiveThunkAddress(123),
            num_parms: 1,
            return_value_offset: u16::MAX,
        })
    }

    unsafe fn find_exec_schema(&self, owner: &str, member: &str) -> Result<(FunctionMetadata, FunctionSchema), String> {
        if self.shared {
            return Err("Shared exec wrappers".into());
        }
        Ok((
            unsafe { self.find_function(owner, member)? },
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
    }
}

#[test]
fn exec_resolver_uses_unique_wrapper_not_shared_dummy_body() {
    let context = unsafe {
        KismetContext::new(
            Fixture { shared: false },
            ExecEnvironment {
                module_base: 1,
                frame_step: 2,
                frame_step_explicit: 3,
                frame_code_offset: 0,
            },
        )
    };

    let resolver = unsafe {
        unchained_macros_kismet::KismetExecResolver::<()>::new(
            "/Script/Fixture.Library",
            "PrintWarning",
            &[Parameter {
                kind: "StrProperty",
                size: std::mem::size_of::<FString>(),
            }],
            None,
        )
    };

    assert_eq!(unsafe { resolver.resolve(&context) }.unwrap().get(), 123);
}

#[test]
fn ambiguous_exec_wrapper_is_rejected_before_attachment() {
    let context = unsafe {
        KismetContext::new(
            Fixture { shared: true },
            ExecEnvironment {
                module_base: 1,
                frame_step: 2,
                frame_step_explicit: 3,
                frame_code_offset: 0,
            },
        )
    };

    let resolver = unsafe {
        unchained_macros_kismet::KismetExecResolver::<()>::new(
            "/Script/Fixture.Library",
            "PrintWarning",
            &[Parameter {
                kind: "StrProperty",
                size: std::mem::size_of::<FString>(),
            }],
            None,
        )
    };

    assert!(unsafe { resolver.resolve(&context) }
        .unwrap_err()
        .contains("Shared exec wrappers"));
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

struct NoArgsReflection;

unsafe impl Reflection for NoArgsReflection {
    unsafe fn find_function(&self, _: &str, _: &str) -> Result<FunctionMetadata, String> {
        Ok(FunctionMetadata {
            is_native: true,
            is_static: true,
            network: unchained_macros_kismet::NetworkRole::Local,
            exec_thunk: LiveThunkAddress(noargs_original as *const () as usize),
            num_parms: 0,
            return_value_offset: u16::MAX,
        })
    }

    unsafe fn find_exec_schema(&self, owner: &str, member: &str) -> Result<(FunctionMetadata, FunctionSchema), String> {
        Ok((
            unsafe { self.find_function(owner, member)? },
            FunctionSchema {
                function_identity: 43,

                parameters: vec![],
            },
        ))
    }
}

#[test]
fn noargs_entry_observes_bounded_callback_reentry() {
    let context = unsafe {
        KismetContext::new(
            NoArgsReflection,
            ExecEnvironment {
                module_base: 1,
                frame_step: 2,
                frame_step_explicit: 3,
                frame_code_offset: 0,
            },
        )
    };

    let address = unsafe {
        Library::__UNCHAINED_EXEC_Library_NoArgs_RESOLVER
            .implementation
            .resolve(&context)
    }
    .unwrap();

    unsafe { Library::__UNCHAINED_EXEC_Library_NoArgs_BINDING.initialize_address(address) }.unwrap();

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
