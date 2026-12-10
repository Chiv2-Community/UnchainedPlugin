//! Bounded analysis of native calls in reflected Unreal exec thunks.

use crate::rpc::{ImageThunkAddress, LiveThunkAddress};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, Mnemonic, OpKind, Register};
use std::ops::Range;
use windows::Win32::{
    Foundation::HMODULE,
    System::{
        Diagnostics::Debug::RtlLookupFunctionEntry,
        Memory::{
            VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
            PAGE_EXECUTE_WRITECOPY, PAGE_GUARD,
        },
        ProcessStatus::{GetModuleInformation, MODULEINFO},
        Threading::GetCurrentProcess,
    },
};

/// Verified executable addresses and the host's FFrame layout.
#[derive(Clone, Copy, Debug)]
pub struct ExecEnvironment {
    pub module_base: usize,
    /// Native entries, never binding wrappers or detour trampolines.
    pub frame_step: usize,
    pub frame_step_explicit: usize,
    pub frame_code_offset: usize,
}

impl ExecEnvironment {
    /// Translate a verified live thunk entry to the scan image's preferred base.
    pub(super) unsafe fn image_thunk_address(
        self,
        LiveThunkAddress(thunk): LiveThunkAddress,
        image_base: u64,
    ) -> Result<ImageThunkAddress, String> {
        unsafe { self.extent(thunk)? };
        thunk
            .checked_sub(self.module_base)
            .and_then(|rva| image_base.checked_add(rva as u64))
            .map(ImageThunkAddress)
            .ok_or_else(|| "Invalid reflected thunk address".into())
    }

    /// Select the thunk parameter convention from the reflected argument count.
    pub(super) unsafe fn resolve_direct_call_target(
        self,
        thunk: LiveThunkAddress,
        arguments: u8,
    ) -> Result<usize, String> {
        if self.module_base == 0 || self.frame_step == 0 || self.frame_step_explicit == 0 {
            return Err("Kismet executable environment contains a null address".into());
        }

        let parameters = if arguments == 0 {
            ExecThunkParameters::NoArguments {
                frame_code_offset: self.frame_code_offset,
            }
        } else {
            ExecThunkParameters::Stepped
        };

        unsafe { self.decode_direct_call_target(thunk, parameters) }
    }

    /// Validate an explicit slot in the UObject instance’s vtable against the first call
    /// after the final parameter step. Later calls may destroy wrapper temporaries.
    /// # Safety
    /// Both addresses must belong to the live module, and the caller must independently verify
    /// which object instance the thunk uses in this build.
    pub(super) unsafe fn verify_virtual(
        self,
        LiveThunkAddress(thunk): LiveThunkAddress,
        target: usize,
        slot: usize,
    ) -> Result<(), String> {
        let code = unsafe { self.extent(thunk)? };
        unsafe { self.verify_vtable_target(target)? };
        let bytes = unsafe { std::slice::from_raw_parts(code.start as *const u8, code.len()) };
        let mut stepped = false;
        let mut matched = None;
        for op in Decoder::with_ip(64, bytes, thunk as u64, DecoderOptions::NONE) {
            if op.is_invalid() {
                return Err("Invalid virtual exec instruction".into());
            }
            if op.mnemonic() != Mnemonic::Call {
                continue;
            }
            if op.op0_kind() == OpKind::NearBranch64
                && [self.frame_step, self.frame_step_explicit].contains(&(op.near_branch_target() as usize))
            {
                stepped = true;
                matched = None;
            } else if stepped && matched.is_none() {
                matched = Some(
                    op.op0_kind() == OpKind::Memory
                        && op.memory_base().is_gpr64()
                        && op.memory_index() == Register::None
                        && op.memory_displacement64() == slot as u64,
                );
            }
        }
        if matched == Some(true) {
            Ok(())
        } else {
            Err(format!("Virtual exec does not call expected slot {slot:#x}"))
        }
    }

    unsafe fn executable_range(self, address: usize, end: usize) -> bool {
        let mut info = MEMORY_BASIC_INFORMATION::default();

        let read = unsafe {
            VirtualQuery(
                Some(address as *const _),
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };

        read != 0
            && info.AllocationBase as usize == self.module_base
            && info.State == MEM_COMMIT
            && !info.Protect.contains(PAGE_GUARD)
            && (info.Protect.0 & (PAGE_EXECUTE_READ.0 | PAGE_EXECUTE_READWRITE.0 | PAGE_EXECUTE_WRITECOPY.0)) != 0
            && (info.BaseAddress as usize)
                .checked_add(info.RegionSize)
                .is_some_and(|limit| end <= limit)
    }

    pub(super) unsafe fn verify_vtable_target(self, target: usize) -> Result<(), String> {
        let end = target.checked_add(1).ok_or("Vtable target address overflow")?;
        if unsafe { self.executable_range(target, end) } {
            Ok(())
        } else {
            Err("Vtable target is outside the game module's executable memory".into())
        }
    }

    pub(super) unsafe fn extent(self, address: usize) -> Result<Range<usize>, String> {
        let mut image = 0;

        let Some(entry) = (unsafe { RtlLookupFunctionEntry(address as u64, &mut image, None).as_ref() }) else {
            return Err("Code has no x64 unwind entry; leaf/no-op bodies are unsupported".into());
        };

        let start = image
            .checked_add(u64::from(entry.BeginAddress))
            .ok_or("Unwind address overflow")? as usize;

        let end = image
            .checked_add(u64::from(entry.EndAddress))
            .ok_or("Unwind address overflow")? as usize;

        if image as usize != self.module_base
            || start != address
            || end <= start
            || !unsafe { self.executable_range(start, end) }
        {
            return Err("Address is not an executable function entry in the game module".into());
        }

        Ok(start..end)
    }

    /// Decode the direct call following parameter handling and return its live target address.
    /// # Safety
    /// The environment and thunk must belong to the live game module. The step addresses
    /// and parameter convention must match the independently verified native declaration.
    pub unsafe fn decode_direct_call_target(
        self,
        thunk: LiveThunkAddress,
        parameters: ExecThunkParameters,
    ) -> Result<usize, String> {
        let mut module = MODULEINFO::default();

        unsafe {
            GetModuleInformation(
                GetCurrentProcess(),
                HMODULE(self.module_base as isize),
                &mut module,
                size_of::<MODULEINFO>() as u32,
            )
        }
        .map_err(|error| error.to_string())?;

        let end = self
            .module_base
            .checked_add(module.SizeOfImage as usize)
            .ok_or("Module range overflow")?;

        let range = unsafe { self.extent(thunk.0) }?;

        if range.end > end {
            return Err("Exec thunk exceeds the game module".into());
        }

        let bytes = unsafe { std::slice::from_raw_parts(range.start as *const u8, range.len()) };

        let target = candidate(
            bytes,
            thunk,
            self.frame_step,
            self.frame_step_explicit,
            self.module_base..end,
            parameters,
        )?;

        unsafe { self.extent(target) }?;

        Ok(target)
    }
}

/// Parameter handling verified from the reflected UFunction metadata.
#[derive(Clone, Copy)]
pub enum ExecThunkParameters {
    /// At least one non-return parameter; require a recognized frame-step call.
    Stepped,
    /// No non-return parameters; require the supported inline Code advancement.
    NoArguments { frame_code_offset: usize },
}

fn registers(instruction: &Instruction, mnemonic: Mnemonic, left: Register, right: Register) -> bool {
    instruction.mnemonic() == mnemonic
        && instruction.op0_kind() == OpKind::Register
        && instruction.op0_register() == left
        && instruction.op1_kind() == OpKind::Register
        && instruction.op1_register() == right
}

fn frame_code(instruction: &Instruction, offset: usize) -> bool {
    instruction.memory_base() == Register::RDX
        && instruction.memory_index() == Register::None
        && instruction.memory_displacement64() == offset as u64
        && instruction.memory_size().size() == 8
}

fn no_argument_advance(instructions: &[Instruction], offset: usize) -> Result<u64, String> {
    for (index, window) in instructions.windows(7).enumerate() {
        let [load, zero, test, save, set, add, store] = window else {
            unreachable!()
        };

        let code = load.op0_register();

        let counter = zero.op0_register();

        let full_counter = counter.full_register();

        if load.mnemonic() != Mnemonic::Mov
            || load.op0_kind() != OpKind::Register
            || !code.is_gpr64()
            || code == Register::RDX
            || load.op1_kind() != OpKind::Memory
            || !frame_code(load, offset)
            || !counter.is_gpr32()
            || full_counter == code
            || full_counter == Register::RDX
            || !registers(zero, Mnemonic::Xor, counter, counter)
            || !registers(test, Mnemonic::Test, code, code)
            || save.mnemonic() != Mnemonic::Mov
            || save.op0_kind() != OpKind::Register
            || !save.op0_register().is_gpr64()
            || save.op1_kind() != OpKind::Register
            || save.op1_register() != Register::R8
            || [Register::RDX, code, full_counter].contains(&save.op0_register())
            || set.mnemonic() != Mnemonic::Setne
            || set.op0_kind() != OpKind::Register
            || !set.op0_register().is_gpr8()
            || set.op0_register().full_register() != full_counter
            || matches!(
                set.op0_register(),
                Register::AH | Register::BH | Register::CH | Register::DH
            )
            || !registers(add, Mnemonic::Add, full_counter, code)
            || store.mnemonic() != Mnemonic::Mov
            || store.op0_kind() != OpKind::Memory
            || !frame_code(store, offset)
            || store.op1_kind() != OpKind::Register
            || store.op1_register() != full_counter
        {
            continue;
        }

        // The prefix must not call helpers, branch around advancement, or replace the frame.
        if instructions[..index].iter().any(|instruction| {
            instruction.flow_control() != FlowControl::Next
                || (instruction.op0_kind() == OpKind::Register
                    && instruction.op0_register().full_register() == Register::RDX)
        }) {
            return Err("Unsupported prefix before no-argument frame advancement".into());
        }

        return Ok(store.next_ip());
    }

    Err("No supported no-argument frame advancement".into())
}

fn candidate(
    bytes: &[u8],
    LiveThunkAddress(thunk): LiveThunkAddress,
    step: usize,
    explicit: usize,
    module: Range<usize>,
    parameters: ExecThunkParameters,
) -> Result<usize, String> {
    let instructions: Vec<_> = Decoder::with_ip(64, bytes, thunk as u64, DecoderOptions::NONE)
        .into_iter()
        .collect();

    let no_arguments = match parameters {
        ExecThunkParameters::Stepped => None,
        ExecThunkParameters::NoArguments { frame_code_offset } => {
            Some(no_argument_advance(&instructions, frame_code_offset)?)
        }
    };

    let mut target = None;

    let mut stepped = false;

    for instruction in instructions {
        if instruction.is_invalid() {
            return Err("Invalid instruction in exec thunk".into());
        }

        if instruction.mnemonic() == Mnemonic::Call {
            if instruction.op0_kind() != OpKind::NearBranch64 {
                return Err("Indirect calls in exec thunks require a resolver for the object instance".into());
            }

            let callee = instruction.near_branch_target() as usize;

            if callee == step || callee == explicit {
                if no_arguments.is_some() {
                    return Err("Frame stepping contradicts no-argument metadata".into());
                }

                stepped = true;

                target = None;
            } else if (stepped || no_arguments.is_some_and(|ready| instruction.ip() >= ready)) && target.is_none() {
                if !module.contains(&callee) {
                    return Err("Exec callee is outside the game module".into());
                }

                target = Some(callee);
            }
        } else if matches!(
            instruction.flow_control(),
            FlowControl::UnconditionalBranch | FlowControl::ConditionalBranch
        ) {
            if no_arguments.is_some() && target.is_none() {
                return Err("Branch before no-argument native body".into());
            }

            let destination = instruction.near_branch_target() as usize;

            if !(thunk..thunk + bytes.len()).contains(&destination) {
                return Err("Exec thunk has an unsupported tail/external branch".into());
            }
        } else if instruction.flow_control() == FlowControl::IndirectBranch {
            return Err("Exec thunk has an indirect tail branch".into());
        }
    }

    target.ok_or_else(|| "No direct native body after parameter handling; inlined thunks are unsupported".into())
}

#[cfg(test)]
mod tests {
    use super::{candidate, ExecThunkParameters, LiveThunkAddress};

    fn decode(bytes: &[u8], parameters: ExecThunkParameters) -> Result<usize, String> {
        candidate(
            bytes,
            LiveThunkAddress(0x1000),
            0x1100,
            0x1200,
            0x1000..0x2000,
            parameters,
        )
    }

    fn call(bytes: &mut Vec<u8>, target: usize) {
        let next = 0x1000 + bytes.len() + 5;

        bytes.push(0xe8);

        bytes.extend_from_slice(&i32::try_from(target as isize - next as isize).unwrap().to_le_bytes());
    }

    #[test]
    fn direct_body_precedes_cleanup_after_the_final_step() {
        let mut bytes = Vec::new();

        call(&mut bytes, 0x1100);

        call(&mut bytes, 0x1200);

        call(&mut bytes, 0x1300);

        call(&mut bytes, 0x1400);

        bytes.push(0xc3);

        assert_eq!(decode(&bytes, ExecThunkParameters::Stepped), Ok(0x1300));
    }

    // Synthetic Code += (Code != nullptr), saving the VM result pointer in a nonvolatile register.
    const ADVANCE: &[u8] = &[
        0x48, 0x8b, 0x42, 0x48, // mov rax, [rdx+0x48]
        0x31, 0xc9, // xor ecx, ecx
        0x48, 0x85, 0xc0, // test rax, rax
        0x4c, 0x89, 0xc3, // mov rbx, r8
        0x0f, 0x95, 0xc1, // setne cl
        0x48, 0x01, 0xc1, // add rcx, rax
        0x48, 0x89, 0x4a, 0x48, // mov [rdx+0x48], rcx
    ];

    const ALTERNATE_ADVANCE: &[u8] = &[
        0x4c, 0x8b, 0x4a, 0x48, // mov r9, [rdx+0x48]
        0x31, 0xc0, // xor eax, eax
        0x4d, 0x85, 0xc9, // test r9, r9
        0x4c, 0x89, 0xc7, // mov rdi, r8
        0x0f, 0x95, 0xc0, // setne al
        0x4c, 0x01, 0xc8, // add rax, r9
        0x48, 0x89, 0x42, 0x48, // mov [rdx+0x48], rax
    ];

    fn no_arguments(bytes: &[u8]) -> Result<usize, String> {
        decode(
            bytes,
            ExecThunkParameters::NoArguments {
                frame_code_offset: 0x48,
            },
        )
    }

    #[test_case::test_case(ADVANCE; "static return storage")]
    #[test_case::test_case(ALTERNATE_ADVANCE; "instance return storage")]
    fn no_arguments_selects_body_before_conditional_cleanup(advance: &[u8]) {
        let mut bytes = advance.to_vec();

        call(&mut bytes, 0x1300);

        bytes.extend_from_slice(&[0x74, 0x05]); // Skip cleanup, not the native body.
        call(&mut bytes, 0x1400);

        bytes.push(0xc3);

        assert_eq!(no_arguments(&bytes).unwrap(), 0x1300);

        assert!(decode(&bytes, ExecThunkParameters::Stepped).is_err());

        assert!(decode(
            &bytes,
            ExecThunkParameters::NoArguments {
                frame_code_offset: 0x40
            }
        )
        .is_err());
    }

    #[test]
    fn no_arguments_does_not_accept_an_arbitrary_first_call() {
        let mut bytes = Vec::new();

        call(&mut bytes, 0x1300);

        bytes.push(0xc3);

        assert!(no_arguments(&bytes).is_err());

        bytes = vec![0x48, 0x89, 0xca]; // Replace the frame register.
        bytes.extend_from_slice(ADVANCE);

        call(&mut bytes, 0x1300);

        bytes.push(0xc3);

        assert!(no_arguments(&bytes).is_err());

        bytes.clear();

        call(&mut bytes, 0x1400); // Constructor/helper before advancement.
        bytes.extend_from_slice(ADVANCE);

        call(&mut bytes, 0x1300);

        bytes.push(0xc3);

        assert!(no_arguments(&bytes).is_err());
    }

    #[test_case::test_case(0x1100; "unexpected frame step")]
    #[test_case::test_case(0x1200; "unexpected explicit step")]
    #[test_case::test_case(0x3000; "outside module")]
    fn no_arguments_rejects_invalid_callees(target: usize) {
        let mut bytes = ADVANCE.to_vec();

        call(&mut bytes, target);

        bytes.push(0xc3);

        assert!(no_arguments(&bytes).is_err());
    }

    #[test_case::test_case(&[0x74, 0]; "branch before body")]
    #[test_case::test_case(&[0xff, 0xd0]; "indirect call")]
    #[test_case::test_case(&[0xc3]; "inlined body")]
    #[test_case::test_case(&[0xe8, 0, 0]; "invalid instruction")]
    fn no_arguments_rejects_unsupported_bodies(body: &[u8]) {
        let mut bytes = ADVANCE.to_vec();

        bytes.extend_from_slice(body);

        assert!(no_arguments(&bytes).is_err());
    }

    #[test]
    fn no_arguments_rejects_changed_advancement_semantics() {
        for (offset, replacement) in [
            (5, 0xc0),  // Zero a different counter.
            (8, 0xc9),  // Test a different pointer.
            (14, 0xc5), // Set CH, not CL.
            (17, 0xc9), // Add the wrong pointer.
            (21, 0x40), // Store to another field.
        ] {
            let mut bytes = ADVANCE.to_vec();

            bytes[offset] = replacement;

            call(&mut bytes, 0x1300);

            bytes.push(0xc3);

            assert!(no_arguments(&bytes).is_err(), "accepted mutation at {offset}");
        }
    }

    #[test_case::test_case(&[0xe8, 0, 0]; "truncated call")]
    #[test_case::test_case(&[0xff, 0x50, 0x20]; "virtual call")]
    #[test_case::test_case(&[0xff, 0xe0]; "indirect tail")]
    #[test_case::test_case(&[0xe9, 0, 1, 0, 0]; "external tail")]
    #[test_case::test_case(&[0xc3]; "inlined or shared leaf")]
    fn unsupported_shapes_do_not_become_callable_addresses(bytes: &[u8]) {
        for parameters in [
            ExecThunkParameters::Stepped,
            ExecThunkParameters::NoArguments {
                frame_code_offset: 0x20,
            },
        ] {
            assert!(decode(bytes, parameters).is_err());
        }
    }
}
