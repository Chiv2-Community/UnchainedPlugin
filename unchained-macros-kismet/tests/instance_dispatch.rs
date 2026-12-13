//! Ordinary instance declarations share one initialization pass for both forms of dispatch.
#![cfg(all(windows, target_arch = "x86_64"))]
#![feature(arbitrary_self_types_pointers)]

use unchained_macros_kismet::{
    kismet_runtime_bindings, ExecEnvironment, FunctionMetadata, KismetContext, LiveThunkAddress, NetworkRole,
    Reflection,
};

pub type BindingSelector = ();

// Give both synthetic wrappers unwind records and the same parameter step.
// The virtual wrapper also calls a destructor on an unrelated object.
core::arch::global_asm!(
    ".text",
    ".globl fixture_step",
    "fixture_step:",
    "ret",
    ".macro wrapper name, dispatch",
    ".globl \\name",
    ".seh_proc \\name",
    "\\name:",
    "push rbx",
    ".seh_pushreg rbx",
    "sub rsp, 32",
    ".seh_stackalloc 32",
    ".seh_endprologue",
    "mov rbx, rcx",
    "call fixture_step",
    ".if \\dispatch == 2",
    "mov rcx, [rbx + 8]",
    "mov rax, [rcx]",
    "call [rax + 8]",
    ".endif",
    "mov rcx, rbx",
    ".if \\dispatch",
    "mov rax, [rcx]",
    "call [rax + 16]",
    "mov rcx, [rbx + 8]",
    "mov rax, [rcx]",
    "call [rax + 8]",
    ".else",
    "call {direct}",
    ".endif",
    "add rsp, 32",
    "pop rbx",
    "ret",
    ".seh_endproc",
    ".endm",
    "wrapper fixture_direct, 0",
    "wrapper fixture_virtual, 1",
    "wrapper fixture_wrong_receiver, 2",
    direct = sym direct,
);

unsafe extern "C" {
    fn fixture_step();
    fn fixture_direct();
    fn fixture_virtual();
    fn fixture_wrong_receiver();
}

struct Fixture {
    wrong_receiver: bool,
}

#[kismet_runtime_bindings("/Script/Test.Fixture")]
impl Fixture {
    unsafe fn ordinary(self: *mut Self, value: u32) -> u32 {}
    unsafe fn dispatched(self: *mut Self, value: u32) -> u32 {}
}

#[inline(never)]
unsafe extern "C" fn direct(_: *mut Fixture, value: u32) -> u32 {
    unsafe { std::ptr::read_volatile(&value) }.wrapping_add(1)
}

unsafe extern "C" fn indirect(_: *mut Fixture, value: u32) -> u32 {
    value.wrapping_add(2)
}

unsafe impl Reflection for Fixture {
    unsafe fn find_function(&self, _: &str, member: &str) -> Result<FunctionMetadata, String> {
        let thunk = match member {
            "ordinary" => fixture_direct,
            "dispatched" if self.wrong_receiver => fixture_wrong_receiver,
            "dispatched" => fixture_virtual,
            _ => unreachable!(),
        };
        Ok(FunctionMetadata {
            is_native: true,
            is_static: false,
            network: NetworkRole::Local,
            exec_thunk: LiveThunkAddress(thunk as *const () as usize),
            num_parms: 2,
            return_value_offset: 0,
        })
    }

    unsafe fn default_object_slot(&self, _: &str, slot: usize) -> Result<usize, String> {
        assert_eq!(slot, 16);
        Ok(indirect as *const () as usize)
    }
}

#[test]
fn instance_bindings_select_the_native_body_before_cleanup() {
    let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }.unwrap();
    let step = fixture_step as *const () as usize;
    let environment = ExecEnvironment {
        module_base: module.0 as usize,
        frame_step: step,
        frame_step_explicit: step,
        frame_code_offset: 0,
    };
    // A later call on the right receiver cannot rescue a different first dispatch.
    let mut invalid = unsafe { KismetContext::new(Fixture { wrong_receiver: true }, environment) };
    let error = unsafe { invalid.initialize_reflected_bindings(()) }.unwrap_err();
    assert!(error.contains("does not match the primary-vtable call"), "{error}");

    let mut context = unsafe { KismetContext::new(Fixture { wrong_receiver: false }, environment) };
    unsafe { context.initialize_reflected_bindings(()) }.unwrap();
    let mut fixture = Fixture { wrong_receiver: false };
    let instance = &mut fixture as *mut Fixture;
    assert_eq!(unsafe { instance.ordinary(40) }, 41);
    assert_eq!(unsafe { instance.dispatched(40) }, 42);
}
