//! Instruction matching for Windows x64 exec thunks.

use iced_x86::{Code, FlowControl, Instruction, Mnemonic, OpKind, Register};

fn matches_register_pair(instruction: &Instruction, mnemonic: Mnemonic, left: Register, right: Register) -> bool {
    instruction.mnemonic() == mnemonic
        && instruction.op0_kind() == OpKind::Register
        && instruction.op0_register() == left
        && instruction.op1_kind() == OpKind::Register
        && instruction.op1_register() == right
}

fn is_frame_code_operand(instruction: &Instruction, operand: u32, offset: usize) -> bool {
    instruction.op_kind(operand) == OpKind::Memory
        && instruction.memory_base() == Register::RDX
        && instruction.memory_index() == Register::None
        && instruction.memory_displacement64() == offset as u64
}

/// Return the instruction address following `FFrame::Code += (Code != nullptr)`
/// in a supported Windows x64 no-argument exec thunk.
pub fn next_ip_after_no_arg_frame_advance(instructions: &[Instruction], offset: usize) -> Result<u64, String> {
    for (index, [load, zero, test, save, set, add, store]) in instructions.array_windows().enumerate() {
        let code = load.op0_register();
        let counter = zero.op0_register();
        let full_counter = counter.full_register();
        let saved_result = save.op0_register();

        if load.code() != Code::Mov_r64_rm64
            || !is_frame_code_operand(load, 1, offset)
            || code == Register::RDX
            || !counter.is_gpr32()
            || full_counter == code
            || full_counter == Register::RDX
            || !matches_register_pair(zero, Mnemonic::Xor, counter, counter)
            || !matches_register_pair(test, Mnemonic::Test, code, code)
            || !matches_register_pair(save, Mnemonic::Mov, saved_result, Register::R8)
            || !saved_result.is_gpr64()
            || [Register::RDX, code, full_counter].contains(&saved_result)
            || set.mnemonic() != Mnemonic::Setne
            || set.op0_kind() != OpKind::Register
            || !set.op0_register().is_gpr8()
            || set.op0_register().full_register() != full_counter
            || matches!(
                set.op0_register(),
                Register::AH | Register::BH | Register::CH | Register::DH
            )
            || !matches_register_pair(add, Mnemonic::Add, full_counter, code)
            || store.code() != Code::Mov_rm64_r64
            || !is_frame_code_operand(store, 0, offset)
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
