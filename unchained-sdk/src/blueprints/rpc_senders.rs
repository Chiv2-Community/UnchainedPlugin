//! Recognize `this->ProcessEvent(this->FindFunctionChecked(NAME_Member), params)` in UHT wrappers.
use binary_bloodhound::{BinaryMatcher, Control, FunctionEntry, InstructionSite, ValueOrigin, VtableCallTracker};
use iced_x86::{FlowControl, Instruction, InstructionInfoFactory, Register};
use patternsleuth::{
    image::Image,
    resolvers::{ensure_one, eval, Result},
    MemoryTrait,
};
use std::collections::HashMap;

thread_local! {
    // iced-x86 reuses its register and memory access buffers across instructions.
    static INSTRUCTION_INFO: std::cell::RefCell<InstructionInfoFactory> =
        std::cell::RefCell::new(InstructionInfoFactory::new());
}

pub(super) fn discover(
    image: &Image<'_>,
    names: HashMap<u64, &'static str>,
    lookup: u64,
    object_table: u64,
    process_event: u64,
) -> Result<HashMap<&'static str, std::result::Result<u64, String>>> {
    let wrappers = BinaryMatcher::address(lookup)
        .callers()
        .root_functions()
        .try_map(|root| contiguous_entry(image, *root.value))
        .walk_disassembly(
            |root| (root.start..root.end, VtableCallTracker::default(), None),
            |(range, mut registers, mut found), op| {
                if !range.contains(&op.ip()) || op.next_ip() > range.end {
                    return Ok(Control::Break);
                }
                // Do not follow a tail jump or decode data beyond a terminating instruction.
                match op.flow_control() {
                    FlowControl::UnconditionalBranch if !range.contains(&op.near_branch_target()) => {
                        return Ok(Control::Break)
                    }
                    FlowControl::IndirectBranch
                    | FlowControl::Interrupt
                    | FlowControl::Exception
                    | FlowControl::XbeginXabortXend => return Ok(Control::Break),
                    _ => (),
                }
                if op.is_call_near()
                    && op.near_branch_target() == lookup
                    && registers.origin(Register::RCX) == Some(&ValueOrigin::EntryRegister(Register::RCX))
                {
                    found = match registers.origin(Register::RDX) {
                        Some(ValueOrigin::GlobalLoad { slot }) => image
                            .memory
                            .u64_le(slot.0)
                            .ok()
                            .and_then(|value| names.get(&value).copied())
                            .map(|member| (member, InstructionSite(op.ip()))),
                        _ => None,
                    };
                }
                let slot = observe_dispatch(op, &mut registers, found.map(|(_, site)| site));
                if let (Some((member, _)), Some(slot)) = (found, slot) {
                    // Controller subclasses may override ProcessEvent. Verify its slot on UObject.
                    let target = object_table
                        .checked_add(slot)
                        .and_then(|entry| image.memory.u64_le(entry).ok());
                    if target == Some(process_event) {
                        return Ok(Control::Return(member));
                    }
                }
                Ok(Control::Continue((range, registers, found)))
            },
        );
    let mut matches = HashMap::<_, Vec<_>>::new();
    for wrapper in eval(image, |ctx| Box::pin(wrappers.resolve(ctx)))? {
        matches.entry(*wrapper.value).or_default().push(wrapper.parent().start);
    }
    Ok(names
        .values()
        .map(|&member| {
            let offset = ensure_one(matches.remove(member).unwrap_or_default())
                .map_err(|e| format!("RPC wrapper for {member}: {e}"))
                .and_then(|start| {
                    start
                        .checked_sub(image.base_address)
                        .ok_or_else(|| "Invalid sender RVA".to_owned())
                });
            (member, offset)
        })
        .collect())
}

/// MSVC can split one sender (e.g. ClientReceiveChat) into contiguous chained unwind entries.
fn contiguous_entry(image: &Image<'_>, mut root: FunctionEntry) -> Result<FunctionEntry> {
    while image
        .get_root_function(root.end)?
        .is_some_and(|next| next.range.start == root.start)
    {
        root.end = image
            .get_function(root.end)?
            .expect("root has a function entry")
            .range
            .end;
    }
    Ok(root)
}

/// Inspect call arguments before `observe` applies the Win64 call clobbers.
fn observe_dispatch(
    op: &Instruction,
    registers: &mut VtableCallTracker,
    lookup: Option<InstructionSite>,
) -> Option<u64> {
    let passes_lookup =
        matches!(registers.origin(Register::RDX), Some(ValueOrigin::CallReturn { site, .. }) if Some(*site) == lookup);
    let call = INSTRUCTION_INFO.with_borrow_mut(|info| registers.observe(op, info))?;
    (passes_lookup
        && call.vptr_byte_offset == 0
        && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX))
    .then_some(call.slot_byte_offset as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    use iced_x86::{Decoder, DecoderOptions};
    use test_case::test_case;

    const PASS_RESULT: &[u8] = &[0x48, 0x89, 0xc2]; // mov rdx, rax
    const RESTORE_THIS: &[u8] = &[0x48, 0x89, 0xf1]; // mov rcx, rsi
    const OTHER_CALL: &[u8] = &[0xe8, 0, 0, 0, 0];

    const CALL_RBX: &[u8] = &[0xff, 0xd3];
    const CALL_TABLE_SLOT: &[u8] = &[0xff, 0x50, 24]; // call [rax+24]
    const LOAD_TABLE: &[u8] = &[0x48, 0x8b, 0x01]; // mov rax, [rcx]

    #[test_case(&[PASS_RESULT, RESTORE_THIS], CALL_RBX, Some(24); "preloaded slot")]
    #[test_case(&[PASS_RESULT, RESTORE_THIS, LOAD_TABLE], CALL_TABLE_SLOT, Some(24); "memory slot")]
    #[test_case(&[OTHER_CALL, PASS_RESULT, RESTORE_THIS], CALL_RBX, None; "result from another call")]
    #[test_case(&[PASS_RESULT], CALL_RBX, None; "receiver not restored")]
    fn dispatch_slot_checks_lookup_and_receiver(arguments: &[&[u8]], call: &[u8], expected: Option<u64>) {
        let prefix = [
            0x48, 0x89, 0xce, // mov rsi, rcx
            0x48, 0x8b, 0x01, // mov rax, [rcx]
            0x48, 0x8b, 0x58, 0x18, // mov rbx, [rax+24]
            0xe8, 0, 0, 0, 0, // call lookup at instruction offset 10
        ];
        let mut registers = VtableCallTracker::default();
        let mut info = InstructionInfoFactory::new();
        let setup = [prefix.as_slice(), &arguments.concat()].concat();
        for op in Decoder::new(64, &setup, DecoderOptions::NONE) {
            registers.observe(&op, &mut info);
        }
        let dispatch = Decoder::new(64, call, DecoderOptions::NONE).decode();
        assert_eq!(
            observe_dispatch(&dispatch, &mut registers, Some(InstructionSite(10))),
            expected
        );
    }
}
