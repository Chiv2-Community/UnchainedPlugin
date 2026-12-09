//! Bounded analysis of native calls in reflected Unreal exec thunks.

use iced_x86::{
    Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register,
};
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
    thunk: usize,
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
                return Err("Indirect calls in exec thunks require an explicit receiver resolver".into());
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

/// Resolve virtual calls by tracing the receiver; no VM frame or step addresses are needed.
pub(crate) unsafe fn virtual_target(
    context: &crate::KismetContext,
    owner: &str,
    thunk: usize,
    validated: Option<bool>,
) -> Result<usize, String> {
    let env = context.environment;
    let code = unsafe { extent(thunk, env.module_base)? };
    let bytes = unsafe { std::slice::from_raw_parts(code.start as *const u8, code.len()) };
    let slot = match validated {
        None => context_slot(bytes, thunk)?,
        Some(validator) => {
            let (check, body) = validated_slots(bytes, thunk)?;
            if validator {
                check
            } else {
                body
            }
        }
    };
    let target = unsafe { context.reflection.default_object_slot(owner, slot)? };
    match unsafe { extent(target, env.module_base) } {
        Ok(body) => return Ok(body.start),
        Err(error) if validated != Some(true) => return Err(error),
        Err(_) => (),
    }
    // A validator may be a leaf stub consisting of a direct jump to the real body.
    let end = target.checked_add(5).ok_or("Invalid validator stub address")?;
    let mut info = MEMORY_BASIC_INFORMATION::default();
    if !unsafe { executable_range(target, end) }
        || unsafe {
            VirtualQuery(
                Some(target as *const _),
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        } == 0
        || info.AllocationBase as usize != env.module_base
    {
        return Err("Invalid validated RPC target".into());
    }
    let stub = unsafe { std::slice::from_raw_parts(target as *const u8, 5) };
    if stub[0] != 0xe9 {
        return Err("Unsupported validator leaf stub".into());
    }
    let offset = i32::from_le_bytes(stub[1..].try_into().unwrap());
    let body = end
        .checked_add_signed(offset as isize)
        .ok_or("Invalid validator jump")?;
    Ok(unsafe { extent(body, env.module_base)? }.start)
}

/// Validate an explicitly verified UObject-receiver slot against the first call
/// after the final parameter step. Later calls may destroy wrapper temporaries.
/// # Safety
/// Both addresses must belong to the live module, and receiver provenance must
/// be independently verified for this thunk and build.
pub(crate) unsafe fn verify_virtual(
    thunk: usize,
    target: usize,
    slot: usize,
    env: crate::ExecEnvironment,
) -> Result<(), String> {
    let code = unsafe { extent(thunk, env.module_base)? };
    unsafe { extent(target, env.module_base)? };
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
            && [env.frame_step, env.frame_step_explicit].contains(&(op.near_branch_target() as usize))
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

unsafe fn executable_range(address: usize, end: usize) -> bool {
    let mut info = MEMORY_BASIC_INFORMATION::default();

    let read = unsafe {
        VirtualQuery(
            Some(address as *const _),
            &mut info,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };

    read != 0
        && info.State == MEM_COMMIT
        && !info.Protect.contains(PAGE_GUARD)
        && (info.Protect.0 & (PAGE_EXECUTE_READ.0 | PAGE_EXECUTE_READWRITE.0 | PAGE_EXECUTE_WRITECOPY.0)) != 0
        && (info.BaseAddress as usize)
            .checked_add(info.RegionSize)
            .is_some_and(|limit| end <= limit)
}

unsafe fn extent(address: usize, base: usize) -> Result<Range<usize>, String> {
    let mut image = 0;

    let entry = unsafe { RtlLookupFunctionEntry(address as u64, &mut image, None).as_ref() }
        .ok_or("Code has no x64 unwind entry; leaf/no-op bodies are unsupported")?;

    let start = image
        .checked_add(u64::from(entry.BeginAddress))
        .ok_or("Unwind address overflow")? as usize;

    let end = image
        .checked_add(u64::from(entry.EndAddress))
        .ok_or("Unwind address overflow")? as usize;

    if image as usize != base || start != address || end <= start || !unsafe { executable_range(start, end) } {
        return Err("Address is not an executable function entry in the game module".into());
    }

    Ok(start..end)
}

/// # Safety
/// `base` must identify the live game module; `step` and `explicit` must be its
/// verified frame-step entry addresses, not Rust wrappers or trampolines.
/// Only use with independently verified direct-call native declarations.
/// `parameters` must match reflection metadata; a return value is not an argument.
pub unsafe fn native_body(
    thunk: usize,
    base: usize,
    step: usize,
    explicit: usize,
    parameters: ExecThunkParameters,
) -> Result<usize, String> {
    let mut module = MODULEINFO::default();

    unsafe {
        GetModuleInformation(
            GetCurrentProcess(),
            HMODULE(base as isize),
            &mut module,
            size_of::<MODULEINFO>() as u32,
        )
    }
    .map_err(|error| error.to_string())?;

    let end = base
        .checked_add(module.SizeOfImage as usize)
        .ok_or("Module range overflow")?;

    let range = unsafe { extent(thunk, base) }?;

    if range.end > end {
        return Err("Exec thunk exceeds the game module".into());
    }

    let bytes = unsafe { std::slice::from_raw_parts(range.start as *const u8, range.len()) };

    let target = candidate(bytes, thunk, step, explicit, base..end, parameters)?;

    unsafe { extent(target, base) }?;

    Ok(target)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    Unknown,
    Context,
    PrimaryTable,
}

type CallSite = (u64, usize);

#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    registers: [Value; 16],
    phase: Phase,
}

impl State {
    fn value(&self, register: Register) -> Value {
        if register.is_gpr64() {
            self.registers[register.number()]
        } else {
            Value::Unknown
        }
    }

    fn call(&mut self, op: &Instruction) -> Result<Option<CallSite>, String> {
        let call = if op.flow_control() == FlowControl::IndirectCall && self.value(Register::RCX) == Value::Context {
            let offset = op.memory_displacement64();
            if self.phase == Phase::Done
                || op.op0_kind() != OpKind::Memory
                || self.value(op.memory_base()) != Value::PrimaryTable
                || op.memory_index() != Register::None
                || op.segment_prefix() != Register::None
                || offset > i32::MAX as u64
                || offset % 8 != 0
            {
                return Err("Unsupported or ambiguous context dispatch".into());
            }
            Some((op.ip(), offset as usize))
        } else if self.phase != Phase::Done && op.flow_control() == FlowControl::IndirectCall {
            return Err("Unexpected call before context dispatch".into());
        } else {
            None
        };
        for register in [
            Register::RAX,
            Register::RCX,
            Register::RDX,
            Register::R8,
            Register::R9,
            Register::R10,
            Register::R11,
        ] {
            self.registers[register.number()] = Value::Unknown;
        }
        Ok(call)
    }

    fn update(&mut self, op: &Instruction, factory: &mut InstructionInfoFactory) {
        let value = match (op.mnemonic(), op.op1_kind()) {
            (Mnemonic::Mov, OpKind::Register) => self.value(op.op1_register()),
            (Mnemonic::Mov, OpKind::Memory)
                if self.value(op.memory_base()) == Value::Context
                    && op.memory_index() == Register::None
                    && op.memory_displacement64() == 0
                    && op.segment_prefix() == Register::None =>
            {
                Value::PrimaryTable
            }
            _ => Value::Unknown,
        };
        for used in factory.info(op).used_registers() {
            let register = used.register().full_register();
            if register.is_gpr64()
                && matches!(
                    used.access(),
                    OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                )
            {
                self.registers[register.number()] = Value::Unknown;
            }
        }
        if op.mnemonic() == Mnemonic::Mov && op.op0_kind() == OpKind::Register && op.op0_register().is_gpr64() {
            self.registers[op.op0_register().number()] = value;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    FirstCall,
    TestVerdict,
    BranchOnVerdict,
    Accepted,
    Done,
}

#[derive(Default)]
struct Slots {
    validator: Option<CallSite>,
    body: Option<CallSite>,
}

fn context_slot(bytes: &[u8], thunk: usize) -> Result<usize, String> {
    discover_slots(bytes, thunk, false)?
        .body
        .map(|site| site.1)
        .ok_or_else(|| "No context dispatch found".into())
}

fn validated_slots(bytes: &[u8], thunk: usize) -> Result<(usize, usize), String> {
    let slots = discover_slots(bytes, thunk, true)?;
    match (slots.validator, slots.body) {
        (Some(check), Some(body)) if check.1 != body.1 => Ok((check.1, body.1)),
        _ => Err("Expected separate validation and implementation slots".into()),
    }
}

/// Supply the walker's PE root lookup with one runtime function covering the verified bytes.
fn function_image(bytes: &[u8], start: u64) -> Result<patternsleuth::image::Image<'_>, String> {
    use object::SectionKind;
    use patternsleuth::{
        image::{pe::PEImage, Image, ImageType},
        Memory, NamedMemorySection,
    };
    if bytes.is_empty() || bytes.len() > 16 * 1024 {
        return Err("Expected a bounded virtual exec thunk".into());
    }
    let size = bytes.len() as u32;
    start
        .checked_add(u64::from(size) + 16)
        .ok_or("Function range overflow")?;
    let end = start + u64::from(size);
    let pdata: Vec<_> = [0, size, size + 12].into_iter().flat_map(u32::to_le_bytes).collect();
    let sections = vec![
        NamedMemorySection::new(".text".into(), start, SectionKind::Text, bytes),
        NamedMemorySection::new(".pdata".into(), end, SectionKind::ReadOnlyData, pdata),
        NamedMemorySection::new(".xdata".into(), end + 12, SectionKind::ReadOnlyData, &[1, 0, 0, 0][..]),
    ];
    Ok(Image::from_memory(
        start,
        Memory::from_sections(sections),
        ImageType::PEImage(PEImage {
            exception_directory_range: end..end + 12,
            exception_children_cache: Default::default(),
        }),
    ))
}

struct DispatchWalk {
    // BinaryBloodhound visits an IP once. Check incoming states even for edges to an already visited IP.
    incoming: std::collections::HashMap<u64, State>,
    slots: Slots,
    validated: bool,
    registers: InstructionInfoFactory,
}

impl DispatchWalk {
    fn edge(&mut self, ip: u64, state: State) -> Result<(), String> {
        if self.incoming.insert(ip, state).is_some_and(|prior| prior != state) {
            return Err("Inconsistent receiver or dispatch across exec paths".into());
        }
        Ok(())
    }

    fn visit(&mut self, op: &Instruction) -> Result<(), String> {
        let mut state = *self.incoming.get(&op.ip()).ok_or("Unexpected exec path")?;
        match state.phase {
            Phase::TestVerdict => {
                if op.mnemonic() != Mnemonic::Test
                    || op.op0_register() != Register::AL
                    || op.op1_register() != Register::AL
                {
                    return Err("Expected test of validator's bool result".into());
                }
                state.phase = Phase::BranchOnVerdict;
            }
            Phase::BranchOnVerdict => {
                let taken = match op.mnemonic() {
                    Mnemonic::Je => Phase::Done,
                    Mnemonic::Jne => Phase::Accepted,
                    _ => return Err("Expected branch on validator's bool result".into()),
                };
                self.edge(op.near_branch_target(), State { phase: taken, ..state })?;
                state.phase = if taken == Phase::Done {
                    Phase::Accepted
                } else {
                    Phase::Done
                };
            }
            _ => match op.flow_control() {
                FlowControl::Return if state.phase == Phase::Done => return Ok(()),
                FlowControl::Return => return Err("Path returns without required context dispatch".into()),
                FlowControl::Call | FlowControl::IndirectCall => {
                    if let Some(site) = state.call(op)? {
                        let slot = if self.validated && state.phase == Phase::FirstCall {
                            state.phase = Phase::TestVerdict;
                            &mut self.slots.validator
                        } else {
                            state.phase = Phase::Done;
                            &mut self.slots.body
                        };
                        if slot.replace(site).is_some_and(|prior| prior != site) {
                            return Err("Paths select different virtual calls".into());
                        }
                    }
                }
                FlowControl::Next => state.update(op, &mut self.registers),
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                    state.update(op, &mut self.registers);
                    self.edge(op.near_branch_target(), state)?;
                    if op.flow_control() == FlowControl::UnconditionalBranch {
                        return Ok(());
                    }
                }
                _ => return Err("Unsupported virtual exec control flow".into()),
            },
        }
        self.edge(op.next_ip(), state)
    }
}

fn discover_slots(bytes: &[u8], thunk: usize, validated: bool) -> Result<Slots, String> {
    use binary_bloodhound::{BinaryMatcher, Control};
    use patternsleuth::resolvers::ResolveError;
    let start = thunk as u64;
    let image = function_image(bytes, start)?;
    let mut entry = State {
        registers: [Value::Unknown; 16],
        phase: Phase::FirstCall,
    };
    entry.registers[Register::RCX.number()] = Value::Context;
    let analysis = std::sync::Mutex::new(DispatchWalk {
        incoming: [(start, entry)].into(),
        slots: Slots::default(),
        validated,
        registers: InstructionInfoFactory::new(),
    });
    patternsleuth::resolvers::eval(&image, |ctx| {
        Box::pin(async {
            let root = BinaryMatcher::address(start).root_functions().ensure_one();
            let instructions = root.disassemble().resolve(ctx).await?;
            let mut ops = std::sync::Arc::unwrap_or_clone(instructions.value);
            ops.sort_unstable_by_key(Instruction::ip);
            if ops.windows(2).any(|pair| pair[0].next_ip() > pair[1].ip()) {
                return Err(ResolveError::new_msg("Overlapping exec instructions"));
            }
            let has_instruction = |ip| ops.binary_search_by_key(&ip, Instruction::ip).is_ok();
            BinaryMatcher::address(start)
                .walk_disassembly(
                    |_| (),
                    |(), op| {
                        let flow = op.flow_control();
                        if matches!(flow, FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch)
                            && (op.near_branch_target() <= op.ip() || !has_instruction(op.near_branch_target()))
                        {
                            return Err(ResolveError::new_msg("Invalid virtual exec branch target"));
                        }
                        if !matches!(flow, FlowControl::Return | FlowControl::UnconditionalBranch)
                            && !has_instruction(op.next_ip())
                        {
                            return Err(ResolveError::new_msg("Missing fallthrough instruction"));
                        }
                        analysis.lock().unwrap().visit(op).map_err(ResolveError::new_msg)?;
                        Ok(if flow == FlowControl::Return {
                            Control::Return(())
                        } else {
                            Control::Continue(())
                        })
                    },
                )
                .resolve(ctx)
                .await?;
            Ok(())
        })
    })
    .map_err(|error| error.to_string())?;
    Ok(analysis.into_inner().unwrap().slots)
}

#[cfg(test)]
mod tests {

    use super::{candidate, context_slot, validated_slots, ExecThunkParameters};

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

        assert_eq!(
            candidate(
                &bytes,
                0x1000,
                0x1100,
                0x1200,
                0x1000..0x2000,
                ExecThunkParameters::Stepped
            )
            .unwrap(),
            0x1300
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

    fn no_arguments(bytes: &[u8]) -> Result<usize, String> {
        candidate(
            bytes,
            0x1000,
            0x1100,
            0x1200,
            0x1000..0x2000,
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

        assert!(candidate(
            &bytes,
            0x1000,
            0x1100,
            0x1200,
            0x1000..0x2000,
            ExecThunkParameters::Stepped
        )
        .is_err());

        assert!(candidate(
            &bytes,
            0x1000,
            0x1100,
            0x1200,
            0x1000..0x2000,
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
            assert!(candidate(bytes, 0x1000, 0x1100, 0x1200, 0x1000..0x2000, parameters).is_err());
        }
    }

    // Save the receiver, step one argument, restore this, load its table and call.
    const THUNK: &[u8] = &[
        0x48, 0x89, 0xce, 0xe8, 0xf8, 0x00, 0x00, 0x00, 0x48, 0x89, 0xf1, 0x48, 0x8b, 0x06, 0xff, 0x90, 0x40, 0x14,
        0x00, 0x00, 0xc3,
    ];

    #[test]
    fn reads_the_slot_from_the_context_dispatch() {
        for offset in [0, 0x1440, 0x1458u32] {
            let mut bytes = THUNK.to_vec();
            bytes[16..20].copy_from_slice(&offset.to_le_bytes());
            assert_eq!(context_slot(&bytes, 0x1000), Ok(offset as usize));
        }
    }

    #[test]
    fn bounded_disassembly_skips_unreachable_bytes_and_rejects_external_branches() {
        let mut bytes = vec![0xeb, 1, 0x0f]; // jump over an incomplete instruction
        bytes.extend_from_slice(THUNK);
        assert_eq!(context_slot(&bytes, 0x1000), Ok(0x1440));
        bytes[1] = 100;
        assert!(context_slot(&bytes, 0x1000).is_err());
    }

    #[test]
    fn validated_dispatch_requires_the_bool_to_guard_a_distinct_body() {
        let mut bytes = THUNK[..20].to_vec();
        bytes.extend_from_slice(&[0x84, 0xc0, 0x74, 12]); // test al,al; je cleanup
        bytes.extend_from_slice(&THUNK[8..]);
        bytes[32] = 0x48; // second call uses a different slot
        let discover = |bytes: &[u8]| validated_slots(bytes, 0x1000);
        assert_eq!(discover(&bytes), Ok((0x1440, 0x1448)));
        assert!(context_slot(&bytes, 0x1000).is_err());
        for (index, value) in [(21, 0xc9), (22, 0x75), (23, 0), (32, 0x40)] {
            let mut invalid = bytes.clone();
            invalid[index] = value;
            assert!(discover(&invalid).is_err());
        }
        assert!(discover(THUNK).is_err());
    }

    #[test]
    fn alternative_frame_steps_join_at_one_dispatch() {
        let mut bytes = THUNK[..3].to_vec();
        bytes.extend_from_slice(&[
            0x74, 7, // je explicit
            0xe8, 0xf6, 0, 0, 0, // call step
            0xeb, 5, // jmp dispatch
            0xe8, 0xef, 1, 0, 0, // call explicit
        ]);
        bytes.extend_from_slice(&THUNK[8..]);
        assert_eq!(context_slot(&bytes, 0x1000), Ok(0x1440));
    }

    #[test]
    fn a_late_edge_cannot_change_the_receiver_at_an_already_visited_dispatch() {
        let mut bytes = vec![
            0x74, 5, // je other_receiver
            0x48, 0x89, 0xce, // mov rsi,rcx
            0xeb, 3, // jmp dispatch
            0x48, 0x89, 0xd6, // other_receiver: mov rsi,rdx
        ];
        bytes.extend_from_slice(&THUNK[8..]); // dispatch: use rsi as the controller
        assert!(context_slot(&bytes, 0x1000)
            .unwrap_err()
            .contains("Inconsistent receiver"));
    }

    #[test]
    fn rejects_wrong_receiver_table_and_offset() {
        for (index, byte) in [(2, 0xd6), (10, 0xd1), (13, 0x07), (16, 0x41), (19, 0xff)] {
            let mut bytes = THUNK.to_vec();
            bytes[index] = byte;
            assert!(context_slot(&bytes, 0x1000).is_err());
        }
    }

    #[test]
    fn rejects_a_second_context_call_or_a_path_skipping_the_call() {
        let mut twice = THUNK[..20].to_vec();
        twice.extend_from_slice(&THUNK[8..]);
        assert!(context_slot(&twice, 0x1000).is_err());
        let mut skipped = THUNK.to_vec();
        skipped.splice(8..8, [0x74, 12]);
        assert!(context_slot(&skipped, 0x1000).is_err());
    }
}
