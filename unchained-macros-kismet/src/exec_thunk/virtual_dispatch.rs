//! Follow the Windows x64 context argument through a forward-only, stepped exec thunk.
use iced_x86::{
    Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register,
};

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
    steps: u8,
    dispatch: Option<CallSite>,
    validator: Option<CallSite>,
}

impl State {
    fn value(&self, register: Register) -> Value {
        if register.is_gpr64() {
            self.registers[register.number()]
        } else {
            Value::Unknown
        }
    }

    fn call(&mut self, op: &Instruction, steps: [usize; 2], arguments: u8) -> Result<(), String> {
        if op.op0_kind() == OpKind::NearBranch64 && steps.contains(&(op.near_branch_target() as usize)) {
            self.steps = self.steps.checked_add(1).ok_or("Too many frame steps")?;
            if self.dispatch.is_some() || self.steps > arguments {
                return Err("Unexpected frame step".into());
            }
        } else if self.value(Register::RCX) == Value::Context {
            let offset = op.memory_displacement64();
            if self.steps != arguments
                || self.dispatch.is_some()
                || op.op0_kind() != OpKind::Memory
                || self.value(op.memory_base()) != Value::PrimaryTable
                || op.memory_index() != Register::None
                || op.segment_prefix() != Register::None
                || offset > i32::MAX as u64
                || offset % 8 != 0
            {
                return Err("Unsupported or ambiguous context dispatch".into());
            }
            self.dispatch = Some((op.ip(), offset as usize));
        } else if self.dispatch.is_none() {
            return Err("Unexpected call before context dispatch".into());
        }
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
        Ok(())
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

pub(super) fn slot(bytes: &[u8], thunk: usize, arguments: u8, steps: [usize; 2]) -> Result<usize, String> {
    walk(bytes, thunk, arguments, steps, None).map(|(_, body)| body.1)
}

/// Both outcomes must test the same validator; only the true edge may call the implementation.
pub(super) fn validated_slots(
    bytes: &[u8],
    thunk: usize,
    arguments: u8,
    steps: [usize; 2],
) -> Result<(usize, usize), String> {
    let (validator, body) = walk(bytes, thunk, arguments, steps, Some(true))?;
    let (failed_validator, denied) = walk(bytes, thunk, arguments, steps, Some(false))?;
    if validator != Some(denied) || failed_validator != validator || body.1 == denied.1 {
        return Err("Expected separate validation and implementation slots".into());
    }
    Ok((denied.1, body.1))
}

fn walk(
    bytes: &[u8],
    thunk: usize,
    arguments: u8,
    steps: [usize; 2],
    verdict: Option<bool>,
) -> Result<(Option<CallSite>, CallSite), String> {
    if arguments == 0 || bytes.is_empty() || bytes.len() > 16 * 1024 {
        return Err("Expected a bounded stepped virtual exec thunk".into());
    }
    let ops: Vec<_> = Decoder::with_ip(64, bytes, thunk as u64, DecoderOptions::NONE)
        .into_iter()
        .collect();
    let mut entry = State {
        registers: [Value::Unknown; 16],
        steps: 0,
        dispatch: None,
        validator: None,
    };
    entry.registers[Register::RCX.number()] = Value::Context;
    let mut incoming = vec![None; ops.len()];
    incoming[0] = Some(entry);
    let mut result = None;
    let mut factory = InstructionInfoFactory::new();
    for (index, op) in ops.iter().enumerate() {
        let Some(mut state) = incoming[index] else { continue };
        if op.is_invalid() {
            return Err("Invalid virtual exec instruction".into());
        }
        match op.flow_control() {
            FlowControl::Return => {
                let dispatch = state.dispatch.ok_or("Path returns without a context dispatch")?;
                let path = (state.validator, dispatch);
                if result.replace(path).is_some_and(|other| other != path) {
                    return Err("Paths select different virtual calls".into());
                }
                continue;
            }
            FlowControl::Call | FlowControl::IndirectCall => {
                state.call(op, steps, arguments)?;
                if let Some(verdict) = verdict {
                    if state.validator.is_none() && state.dispatch.is_some() {
                        let next = validation_edge(&ops, index, verdict)?;
                        state.validator = state.dispatch;
                        if verdict {
                            state.dispatch = None;
                        }
                        merge(&mut incoming[next], state)?;
                        continue;
                    }
                }
            }
            FlowControl::Next => state.update(op, &mut factory),
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                // Reject loops, jumps out of the function, and jumps into instructions.
                let target = ops
                    .binary_search_by_key(&op.near_branch_target(), Instruction::ip)
                    .map_err(|_| "Invalid virtual exec branch target")?;
                if target <= index {
                    return Err("Backward virtual exec branch".into());
                }
                state.update(op, &mut factory);
                merge(&mut incoming[target], state)?;
                if op.flow_control() == FlowControl::UnconditionalBranch {
                    continue;
                }
            }
            _ => return Err("Unsupported virtual exec control flow".into()),
        }
        merge(
            incoming.get_mut(index + 1).ok_or("Unterminated virtual exec thunk")?,
            state,
        )?;
    }
    result.ok_or_else(|| "No context dispatch found".into())
}

fn validation_edge(ops: &[Instruction], call: usize, verdict: bool) -> Result<usize, String> {
    let Some([test, branch]) = ops.get(call + 1..call + 3) else {
        return Err("Missing validation branch".into());
    };
    if test.mnemonic() != Mnemonic::Test
        || test.op0_register() != Register::AL
        || test.op1_register() != Register::AL
        || !matches!(branch.mnemonic(), Mnemonic::Je | Mnemonic::Jne)
    {
        return Err("Expected a conditional branch on the validator's bool result".into());
    }
    let target = ops
        .binary_search_by_key(&branch.near_branch_target(), Instruction::ip)
        .map_err(|_| "Invalid validation edge")?;
    if target <= call + 2 || call + 3 >= ops.len() {
        return Err("Invalid validation branch".into());
    }
    Ok(if verdict == (branch.mnemonic() == Mnemonic::Jne) {
        target
    } else {
        call + 3
    })
}

fn merge(destination: &mut Option<State>, state: State) -> Result<(), String> {
    if destination.is_some_and(|prior| prior != state) {
        return Err("Inconsistent receiver or dispatch across exec paths".into());
    }
    *destination = Some(state);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
            assert_eq!(slot(&bytes, 0x1000, 1, [0x1100, 0x1200]), Ok(offset as usize));
        }
    }

    #[test]
    fn validated_dispatch_requires_the_bool_to_guard_a_distinct_body() {
        let mut bytes = THUNK[..20].to_vec();
        bytes.extend_from_slice(&[0x84, 0xc0, 0x74, 12]); // test al,al; je cleanup
        bytes.extend_from_slice(&THUNK[8..]);
        bytes[32] = 0x48; // second call uses a different slot
        let discover = |bytes: &[u8]| validated_slots(bytes, 0x1000, 1, [0x1100, 0x1200]);
        assert_eq!(discover(&bytes), Ok((0x1440, 0x1448)));
        assert!(slot(&bytes, 0x1000, 1, [0x1100, 0x1200]).is_err());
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
        assert_eq!(slot(&bytes, 0x1000, 1, [0x1100, 0x1200]), Ok(0x1440));
    }

    #[test]
    fn rejects_wrong_receiver_table_step_and_offset() {
        for (index, byte) in [(2, 0xd6), (4, 0xf0), (10, 0xd1), (13, 0x07), (16, 0x41), (19, 0xff)] {
            let mut bytes = THUNK.to_vec();
            bytes[index] = byte;
            assert!(slot(&bytes, 0x1000, 1, [0x1100, 0x1200]).is_err());
        }
    }

    #[test]
    fn rejects_a_second_context_call_or_a_path_skipping_the_call() {
        let mut twice = THUNK[..20].to_vec();
        twice.extend_from_slice(&THUNK[8..]);
        assert!(slot(&twice, 0x1000, 1, [0x1100, 0x1200]).is_err());
        let mut skipped = THUNK.to_vec();
        skipped.splice(8..8, [0x74, 12]);
        assert!(slot(&skipped, 0x1000, 1, [0x1100, 0x1200]).is_err());
    }
}
