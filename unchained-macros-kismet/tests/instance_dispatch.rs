//! Ordinary instance declarations share one initialization pass for both forms of dispatch.
#![cfg(all(windows, target_arch = "x86_64"))]
#![feature(arbitrary_self_types_pointers)]

use std::cell::Cell;
use std::num::NonZeroUsize;
use unchained_macros_core::{initialize_bindings_for, AddressResolver, Resolver};
use unchained_macros_kismet::{
    kismet_runtime_bindings, ExecEnvironment, FunctionMetadata, KismetContext, LiveThunkAddress, NetworkRole,
    Reflection,
};

pub type BindingSelector = ();

static EARLY: Resolver<Early> = Resolver {
    name: "Early",
    implementation: Early,
    filter: None,
};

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
    wrapper fixture_rpc, receive
    wrapper fixture_wrong_receiver, cleanup, dispatch
    .seh_proc fixture_tail_body
    fixture_tail_body:
        push rbx
        .seh_pushreg rbx
        .seh_endprologue
        mov byte ptr [rcx], 1
        pop rbx
        ret
    .seh_endproc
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
    fn fixture_rpc();
    fn fixture_wrong_receiver();
    fn fixture_tail();
}

struct Fixture(bool);

struct Interface;

#[kismet_runtime_bindings("/Script/Test.Interface")]
impl Interface {
    unsafe fn query(self: *mut Self, value: u32) -> u32 {}
}

unsafe extern "C" fn query(_: *mut Interface, value: u32) -> u32 {
    value.wrapping_add(3)
}

struct Early;

impl AddressResolver for Early {
    type Selector = ();
    type Context = ();

    unsafe fn resolve(&self, _: &()) -> Result<NonZeroUsize, String> {
        Ok(NonZeroUsize::new(send as *const () as usize).unwrap())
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
    #[bind_resolved_func(Early, &EARLY)]
    unsafe fn notify(self: *mut Self, value: bool) {}
}

unsafe extern "C" fn send(this: *mut Fixture, value: bool) {
    unsafe { (*this).0 = value };
}

unsafe extern "C" fn receive(this: *mut Fixture, value: bool) {
    unsafe { (*this).0 = !value };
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
        let thunk = match member {
            "ordinary" => fixture_direct,
            "tail" => fixture_tail,
            "notify" => fixture_rpc,
            "dispatched" if self.first_dispatch.replace(false) => fixture_wrong_receiver,
            "dispatched" | "query" => fixture_virtual,
            _ => unreachable!(),
        };
        Ok(FunctionMetadata {
            is_native: true,
            is_static: false,
            network: if member == "notify" {
                NetworkRole::Rpc { with_validation: false }
            } else {
                NetworkRole::Local
            },
            exec_thunk: LiveThunkAddress(thunk as *const () as usize),
            num_parms: match member {
                "tail" => 0,
                "notify" => 1,
                _ => 2,
            },
            return_value_offset: if matches!(member, "tail" | "notify") {
                u16::MAX
            } else {
                0
            },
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
fn instance_bindings_select_the_native_body_before_cleanup() {
    let mut fixture = Fixture(false);
    let instance = &mut fixture as *mut Fixture;
    unsafe { initialize_bindings_for::<Early>(&(), ()).unwrap() };
    unsafe { instance.notify(true) };
    assert!(fixture.0);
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
    unsafe { instance.notify_Implementation(true) };
    assert!(!fixture.0);
    unsafe { instance.tail() };
    assert!(fixture.0);
    assert_eq!(unsafe { instance.ordinary(40) }, 41);
    assert_eq!(unsafe { instance.dispatched(40) }, 42);
    let interface = &mut Interface as *mut Interface;
    assert_eq!(unsafe { interface.query(40) }, 43);
}
