//! Bounded analysis of native calls in reflected Unreal exec thunks.

use crate::rpc::{ImageThunkAddress, LiveThunkAddress};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Mnemonic, OpKind};
use std::ops::Range;
use unchained_macros_core::instruction_utls::next_ip_after_no_arg_frame_advance;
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
    pub(super) unsafe fn resolve_body_call(
        self,
        function: crate::FunctionMetadata,
        arguments: u8,
    ) -> Result<BodyCall, String> {
        if self.module_base == 0 || self.frame_step == 0 || self.frame_step_explicit == 0 {
            return Err("Kismet executable environment contains a null address".into());
        }

        let thunk = function.exec_thunk;
        let range = match unsafe { self.unwind_extent(thunk.0)? } {
            Some(range) => range,
            // NumParms includes the return slot.
            None if !function.is_static && function.num_parms == 0 => return unsafe { self.void_tail_target(thunk) },
            None => return Err("Code has no x64 unwind entry".into()),
        };
        let parameters = if arguments == 0 {
            ExecThunkParameters::NoArguments {
                frame_code_offset: self.frame_code_offset,
            }
        } else {
            ExecThunkParameters::Stepped
        };

        unsafe { self.decode_body_call(range, parameters) }
    }

    // This leaf has no unwind extent. Bound the entire recognized wrapper before reading it.
    unsafe fn void_tail_target(self, LiveThunkAddress(start): LiveThunkAddress) -> Result<BodyCall, String> {
        let end = start.checked_add(size_of::<VoidTail>()).ok_or("Tail thunk overflow")?;
        if !unsafe { self.executable_range(start, end) } {
            return Err("Tail thunk is outside executable memory".into());
        }
        let bytes = unsafe { &*(start as *const VoidTail) };
        let delta = void_tail_displacement(bytes, self.frame_code_offset).ok_or("Unsupported leaf thunk")?;
        let target = end
            .checked_add_signed(delta as isize)
            .ok_or("Tail destination overflow")?;
        unsafe { self.extent(target)? };
        Ok(BodyCall::Direct(target))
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
        unsafe { self.unwind_extent(address)? }.ok_or_else(|| "Code has no x64 unwind entry".into())
    }

    unsafe fn unwind_extent(self, address: usize) -> Result<Option<Range<usize>>, String> {
        let mut image = 0;

        let Some(entry) = (unsafe { RtlLookupFunctionEntry(address as u64, &mut image, None).as_ref() }) else {
            return Ok(None);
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

        Ok(Some(start..end))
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
        unsafe { self.decode_body_call(self.extent(thunk.0)?, parameters)? }.direct()
    }

    unsafe fn decode_body_call(self, range: Range<usize>, parameters: ExecThunkParameters) -> Result<BodyCall, String> {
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

        if range.end > end {
            return Err("Exec thunk exceeds the game module".into());
        }

        let bytes = unsafe { std::slice::from_raw_parts(range.start as *const u8, range.len()) };

        let target = find_body_call(
            bytes,
            LiveThunkAddress(range.start),
            self.frame_step,
            self.frame_step_explicit,
            self.module_base..end,
            parameters,
        )?;

        if let BodyCall::Direct(address) = target {
            unsafe { self.extent(address) }?;
        }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BodyCall {
    Direct(usize),
    // Relative to the live thunk, so discovery can verify the same call in the image.
    Indirect { offset: u64 },
}

impl BodyCall {
    pub(super) fn direct(self) -> Result<usize, String> {
        match self {
            Self::Direct(address) => Ok(address),
            Self::Indirect { .. } => Err("Indirect calls require a reflected instance method".into()),
        }
    }
}

type VoidTail = [u8; 26];

// MSVC leaves RCX untouched, advances FFrame::Code using the unused result register,
// then jumps directly to the body. Accept no prefix, intervening code or indirect jump.
fn void_tail_displacement(bytes: &VoidTail, offset: usize) -> Option<i32> {
    let [
        0x48, 0x8b, 0x42, load, // mov rax,[rdx+disp8]
        0x45, 0x33, 0xc0, 0x48, 0x85, 0xc0, // xor r8d,r8d; test rax,rax
        0x41, 0x0f, 0x95, 0xc0, 0x4c, 0x03, 0xc0, // setne r8b; add r8,rax
        0x4c, 0x89, 0x42, store, 0xe9, a, b, c, d, // mov [rdx+disp8],r8; jmp rel32
    ] = *bytes else { return None };
    (load == store && load <= i8::MAX as u8 && usize::from(load) == offset).then(|| i32::from_le_bytes([a, b, c, d]))
}

fn find_body_call(
    bytes: &[u8],
    LiveThunkAddress(thunk): LiveThunkAddress,
    step: usize,
    explicit: usize,
    module: Range<usize>,
    parameters: ExecThunkParameters,
) -> Result<BodyCall, String> {
    let instructions: Vec<_> = Decoder::with_ip(64, bytes, thunk as u64, DecoderOptions::NONE)
        .into_iter()
        .collect();

    let mut body_search_start = match parameters {
        ExecThunkParameters::Stepped => None,
        ExecThunkParameters::NoArguments { frame_code_offset } => {
            Some(next_ip_after_no_arg_frame_advance(&instructions, frame_code_offset)?)
        }
    };

    let mut target = None;

    for instruction in instructions {
        if instruction.is_invalid() {
            return Err("Invalid instruction in exec thunk".into());
        }

        if instruction.mnemonic() == Mnemonic::Call {
            let after_parameters = body_search_start.is_some_and(|start| instruction.ip() >= start);
            if instruction.op0_kind() != OpKind::NearBranch64 {
                match target {
                    None if after_parameters => {
                        target = Some(BodyCall::Indirect {
                            offset: instruction.ip() - thunk as u64,
                        })
                    }
                    // Cleanup can call destructors. Receiver discovery must still prove a unique call.
                    Some(BodyCall::Indirect { .. }) => {}
                    _ => return Err("Indirect calls outside the native dispatch are unsupported".into()),
                }
                continue;
            }

            let callee = instruction.near_branch_target() as usize;

            if callee == step || callee == explicit {
                if matches!(target, Some(BodyCall::Indirect { .. })) {
                    return Err("Indirect call before the final parameter step".into());
                }
                if matches!(parameters, ExecThunkParameters::NoArguments { .. }) {
                    return Err("Frame stepping contradicts no-argument metadata".into());
                }

                body_search_start = Some(instruction.next_ip());
                target = None;
            } else if target.is_none() && after_parameters {
                if !module.contains(&callee) {
                    return Err("Exec callee is outside the game module".into());
                }

                target = Some(BodyCall::Direct(callee));
            }
        } else if matches!(
            instruction.flow_control(),
            FlowControl::UnconditionalBranch | FlowControl::ConditionalBranch
        ) {
            if matches!(parameters, ExecThunkParameters::NoArguments { .. }) && target.is_none() {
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

    target.ok_or_else(|| "No native body after parameter handling; inlined thunks are unsupported".into())
}

#[cfg(test)]
mod tests {
    use super::{find_body_call, BodyCall, ExecThunkParameters, LiveThunkAddress};
    use test_case::test_case;

    fn decode(bytes: &[u8], parameters: ExecThunkParameters) -> Result<BodyCall, String> {
        find_body_call(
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
        call(&mut bytes, 0x1500); // A helper between steps is not the final body.
        call(&mut bytes, 0x1200);

        call(&mut bytes, 0x1300);

        call(&mut bytes, 0x1400);

        bytes.push(0xc3);

        assert_eq!(
            decode(&bytes, ExecThunkParameters::Stepped),
            Ok(BodyCall::Direct(0x1300))
        );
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

    fn no_arguments(bytes: &[u8]) -> Result<BodyCall, String> {
        decode(
            bytes,
            ExecThunkParameters::NoArguments {
                frame_code_offset: 0x48,
            },
        )
    }

    #[test]
    fn no_argument_indirect_dispatch_requires_receiver_verification() {
        let bytes = [ADVANCE, &[0xff, 0x50, 0x20, 0xc3]].concat();
        let call = no_arguments(&bytes).unwrap();
        assert_eq!(
            call,
            BodyCall::Indirect {
                offset: ADVANCE.len() as u64
            }
        );
        assert!(call.direct().is_err());
    }

    #[test_case(ADVANCE; "static return storage")]
    #[test_case(ALTERNATE_ADVANCE; "instance return storage")]
    fn no_arguments_selects_body_before_conditional_cleanup(advance: &[u8]) {
        let mut bytes = advance.to_vec();
        call(&mut bytes, 0x1300);
        bytes.extend_from_slice(&[0x74, 0x05]); // Skip cleanup, not the native body.
        call(&mut bytes, 0x1400);
        bytes.push(0xc3);

        assert_eq!(no_arguments(&bytes).unwrap().direct(), Ok(0x1300));
    }

    fn with_body(prefix: &[u8], target: usize) -> Vec<u8> {
        let mut bytes = prefix.to_vec();
        call(&mut bytes, target);
        bytes.push(0xc3);
        bytes
    }

    #[test_case(ExecThunkParameters::Stepped; "missing step")]
    #[test_case(ExecThunkParameters::NoArguments { frame_code_offset: 0x40 }; "wrong frame offset")]
    fn rejects_mismatched_parameter_metadata(parameters: ExecThunkParameters) {
        assert!(decode(&with_body(ADVANCE, 0x1300), parameters).is_err());
    }

    #[test_case(&[], &[]; "missing frame advancement")]
    #[test_case(&[0x48, 0x89, 0xca], ADVANCE; "frame register replaced before advancement")]
    #[test_case(&[0xe8, 0, 0, 0, 0], ADVANCE; "helper called before advancement")]
    fn no_arguments_requires_valid_frame_advancement(prefix: &[u8], advance: &[u8]) {
        assert!(no_arguments(&with_body(&[prefix, advance].concat(), 0x1300)).is_err());
    }

    #[test_case(0x1100; "unexpected frame step")]
    #[test_case(0x1200; "unexpected explicit step")]
    #[test_case(0x3000; "outside module")]
    fn no_arguments_rejects_invalid_callees(target: usize) {
        assert!(no_arguments(&with_body(ADVANCE, target)).is_err());
    }

    #[test]
    fn no_arguments_rejects_branch_before_body() {
        let mut bytes = ADVANCE.to_vec();
        bytes.extend_from_slice(&[0x74, 0]);
        call(&mut bytes, 0x1300);
        assert!(no_arguments(&bytes).unwrap_err().contains("Branch before"));
    }

    #[test_case(5, 0xc0; "zero a different counter")]
    #[test_case(8, 0xc9; "test a different pointer")]
    #[test_case(14, 0xc5; "set CH instead of CL")]
    #[test_case(17, 0xc9; "add the wrong pointer")]
    #[test_case(21, 0x40; "store to another field")]
    fn no_arguments_rejects_changed_advancement_semantics(offset: usize, replacement: u8) {
        let mut bytes = with_body(ADVANCE, 0x1300);
        bytes[offset] = replacement;
        assert!(no_arguments(&bytes).is_err());
    }

    #[test_case(&[0xe8, 0, 0], "Invalid instruction"; "truncated call")]
    #[test_case(&[0xff, 0x50, 0x20], "Indirect calls"; "virtual call")]
    #[test_case(&[0xff, 0xe0], "indirect tail"; "indirect tail")]
    #[test_case(&[0xe9, 0, 1, 0, 0], "external branch"; "external tail")]
    fn unsupported_instructions_after_body_are_rejected(suffix: &[u8], diagnostic: &str) {
        let mut stepped = Vec::new();
        call(&mut stepped, 0x1100);
        let mut no_args = ADVANCE.to_vec();
        for bytes in [&mut stepped, &mut no_args] {
            call(bytes, 0x1300);
            bytes.extend_from_slice(suffix);
        }
        assert!(decode(&stepped, ExecThunkParameters::Stepped)
            .unwrap_err()
            .contains(diagnostic));
        assert!(no_arguments(&no_args).unwrap_err().contains(diagnostic));
    }

    #[test_case(32, |_| {}, Some(-256); "backward jump")]
    #[test_case(40, |_| {}, None; "wrong frame offset")]
    #[test_case(32, |b| b[20] = 40, None; "store to a different frame field")]
    #[test_case(128, |b| { b[3] = 128; b[20] = 128; }, None; "negative frame displacement")]
    #[test_case(32, |b| b[12] = 0x94, None; "advance on null")]
    #[test_case(32, |b| b[21] = 0xe8, None; "call instead of tail jump")]
    fn void_tail_requires_exact_wrapper(offset: usize, change: fn(&mut super::VoidTail), expected: Option<i32>) {
        let mut bytes = [
            0x48, 0x8b, 0x42, 32, 0x45, 0x33, 0xc0, 0x48, 0x85, 0xc0, 0x41, 0x0f, 0x95, 0xc0, 0x4c, 0x03, 0xc0, 0x4c,
            0x89, 0x42, 32, 0xe9, 0, 0xff, 0xff, 0xff,
        ];
        change(&mut bytes);
        assert_eq!(super::void_tail_displacement(&bytes, offset), expected);
    }

    #[test]
    fn frame_advance_without_native_body_is_rejected() {
        assert!(no_arguments(ADVANCE).unwrap_err().contains("No native body"));
    }
}
