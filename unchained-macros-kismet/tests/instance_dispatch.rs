//! Early RPC bindings and reflected instance dispatch share a controller.
#![cfg(all(windows, target_arch = "x86_64"))]
#![feature(arbitrary_self_types_pointers)]

use std::{cell::Cell, ffi::c_void, num::NonZeroUsize};
use unchained_macros_core::{initialize_bindings_for, AddressResolver, Resolver};
use unchained_macros_kismet::{
    kismet_runtime_bindings, ExecEnvironment, FunctionMetadata, KismetContext, LiveThunkAddress, NetworkRole,
    Reflection,
};

pub type BindingSelector = ();

static SENDER: Resolver<Early> = early("Sender", || send as *const () as usize);
static EXEC: Resolver<Early> = early("Exec", || exec as *const () as usize);

// Stepped wrappers have unwind records and the same step. Only the order of the
// receiver call and unrelated cleanup distinguishes the two virtual cases.
core::arch::global_asm!(
    r#"
    .text
    .globl fixture_step
    fixture_step:
        ret

    .macro dispatch slot=16
        mov rcx, rbx
        mov rax, [rcx]
        call [rax + \slot]
    .endm
    .macro receive
        dispatch 24
    .endm
    .macro cleanup
        mov rcx, [rbx + 8]
        mov rax, [rcx]
        call [rax + 8]
    .endm
    .macro ordinary
        mov rcx, rbx
        call {direct}
    .endm
    .macro wrapper name, first, second
        .globl \name
        .seh_proc \name
    \name:
        push rbx
        .seh_pushreg rbx
        sub rsp, 32
        .seh_stackalloc 32
        .seh_endprologue
        mov rbx, rcx
        call fixture_step
        \first
        \second
        add rsp, 32
        pop rbx
        ret
        .seh_endproc
    .endm
    wrapper fixture_direct, ordinary
    wrapper fixture_virtual, dispatch, cleanup
    .macro cleanup_loop
    1:
        cleanup
        test eax, eax
        jne 1b
    .endm
    wrapper fixture_interface, dispatch, cleanup_loop
    wrapper fixture_rpc, receive
    wrapper fixture_wrong_receiver, cleanup, dispatch
    .macro mark_called
        mov byte ptr [rbx], 1
    .endm
    wrapper fixture_tail_body, mark_called
    .globl fixture_tail
    fixture_tail:
        mov rax, [rdx + 32]
        .byte 0x45, 0x33, 0xc0
        test rax, rax
        setne r8b
        .byte 0x4c, 0x03, 0xc0
        mov [rdx + 32], r8
        .byte 0xe9
        .long fixture_tail_body - . - 4
    "#,
    direct = sym direct,
);

unsafe extern "C" {
    fn fixture_step();
    fn fixture_direct();
    fn fixture_virtual();
    fn fixture_interface();
    fn fixture_rpc();
    fn fixture_wrong_receiver();
    fn fixture_tail();
}

#[repr(C)]
struct Fixture {
    was_called: bool,
}

struct Interface;

#[kismet_runtime_bindings("/Script/Test.Interface")]
impl Interface {
    unsafe fn query(self: *mut Self, value: u32) -> u32 {}
}

unsafe extern "C" fn query(_: *mut Interface, value: u32) -> u32 {
    value.wrapping_add(3)
}

struct Early(fn() -> usize);

const fn early(name: &'static str, address: fn() -> usize) -> Resolver<Early> {
    Resolver {
        name,
        implementation: Early(address),
        filter: None,
    }
}

impl AddressResolver for Early {
    type Selector = ();
    type Context = ();

    unsafe fn resolve(&self, _: &()) -> Result<NonZeroUsize, String> {
        Ok(NonZeroUsize::new((self.0)()).unwrap())
    }
}

struct ReflectionFixture {
    first_dispatch: Cell<bool>,
}

#[kismet_runtime_bindings("/Script/Test.Fixture")]
impl Fixture {
    unsafe fn ordinary(self: *mut Self, value: u32) -> u32 {}
    unsafe fn dispatched(self: *mut Self, value: u32) -> u32 {}
    unsafe fn tail(self: *mut Self) {}
    #[rpc]
    #[bind_resolved_func(Early, &SENDER)]
    unsafe fn notify(self: *mut Self, value: bool) {}
    #[bind_resolved_func(Early, &EXEC)]
    unsafe fn execnotify(context: *mut c_void, frame: *mut c_void, result: *mut c_void) {}
}

unsafe extern "C" fn exec(context: *mut c_void, _: *mut c_void, _: *mut c_void) {
    unsafe { (*context.cast::<Fixture>()).was_called = false };
}

unsafe extern "C" fn send(this: *mut Fixture, value: bool) {
    unsafe { (*this).was_called = value };
}

unsafe extern "C" fn receive(this: *mut Fixture, value: bool) {
    unsafe { (*this).was_called = !value };
}

#[inline(never)]
unsafe extern "C" fn direct(_: *mut Fixture, value: u32) -> u32 {
    unsafe { std::ptr::read_volatile(&value) }.wrapping_add(1)
}

unsafe extern "C" fn indirect(_: *mut Fixture, value: u32) -> u32 {
    value.wrapping_add(2)
}

unsafe impl Reflection for ReflectionFixture {
    fn interface_reader(&self, owner: &str) -> Option<unchained_macros_kismet::InterfaceSlot> {
        match owner {
            "/Script/Test.Interface" => Some(|slot| {
                assert_eq!(slot, 16);
                Ok(query as *const () as usize)
            }),
            _ => None,
        }
    }

    unsafe fn find_function(&self, _: &str, member: &str) -> Result<FunctionMetadata, String> {
        let metadata = |thunk: unsafe extern "C" fn(), num_parms, return_value_offset| FunctionMetadata {
            is_native: true,
            is_static: false,
            network: NetworkRole::Local,
            exec_thunk: LiveThunkAddress(thunk as *const () as usize),
            num_parms,
            return_value_offset,
        };
        Ok(match member {
            "ordinary" => metadata(fixture_direct, 2, 0),
            "tail" => metadata(fixture_tail, 0, u16::MAX),
            "notify" => FunctionMetadata {
                network: NetworkRole::Rpc { with_validation: false },
                ..metadata(fixture_rpc, 1, u16::MAX)
            },
            "dispatched" if self.first_dispatch.replace(false) => metadata(fixture_wrong_receiver, 2, 0),
            "dispatched" => metadata(fixture_virtual, 2, 0),
            "query" => metadata(fixture_interface, 2, 0),
            _ => unreachable!(),
        })
    }

    unsafe fn default_object_slot(&self, _: &str, slot: usize) -> Result<usize, String> {
        match slot {
            16 => Ok(indirect as *const () as usize),
            24 => Ok(receive as *const () as usize),
            _ => unreachable!(),
        }
    }
}

#[test]
fn early_bindings_survive_reflection_retry_and_instance_dispatch() {
    let mut fixture = Fixture { was_called: false };
    let instance = &mut fixture as *mut Fixture;
    unsafe { initialize_bindings_for::<Early>(&(), ()).unwrap() };
    unsafe { instance.notify(true) };
    assert!(fixture.was_called);
    unsafe { Fixture::execnotify(instance.cast(), std::ptr::null_mut(), std::ptr::null_mut()) };
    assert!(!fixture.was_called);
    let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.unwrap();
    let step = fixture_step as *const () as usize;
    let environment = ExecEnvironment {
        module_base: module.0 as usize,
        frame_step: step,
        frame_step_explicit: step,
        frame_code_offset: 32,
    };
    // A later call on the right receiver cannot rescue a different first dispatch.
    let reflection = ReflectionFixture {
        first_dispatch: Cell::new(true),
    };
    let mut context = unsafe { KismetContext::new(reflection, environment) };
    let error = unsafe { context.initialize_reflected_bindings(()) }.unwrap_err();
    assert!(error.contains("does not match the primary-vtable call"), "{error}");

    unsafe { context.initialize_reflected_bindings(()) }.unwrap();
    unsafe { instance.notify(true) };
    assert!(fixture.was_called);
    unsafe { instance.notify_Implementation(true) };
    assert!(!fixture.was_called);
    unsafe { instance.tail() };
    assert!(fixture.was_called);
    assert_eq!(unsafe { instance.ordinary(40) }, 41);
    assert_eq!(unsafe { instance.dispatched(40) }, 42);
    let interface = &mut Interface as *mut Interface;
    assert_eq!(unsafe { interface.query(40) }, 43);
}
