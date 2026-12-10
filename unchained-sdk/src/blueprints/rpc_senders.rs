//! Recognize `this->ProcessEvent(this->FindFunctionChecked(NAME_Member), params)` in UHT wrappers.
use binary_bloodhound::{BinaryMatcher, Control, FunctionEntry, InstructionSite, ValueOrigin, VtableCallTracker};
use iced_x86::{FlowControl, Instruction, InstructionInfoFactory, OpKind, Register};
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
                if let Some((member, site)) = found {
                    // Controller subclasses may override ProcessEvent. Verify its slot on UObject.
                    let target = dispatch_slot(op, &registers, site)
                        .and_then(|slot| object_table.checked_add(slot))
                        .and_then(|entry| image.memory.u64_le(entry).ok());
                    if target == Some(process_event) {
                        return Ok(Control::Return(member));
                    }
                }
                INSTRUCTION_INFO.with_borrow_mut(|info| registers.observe(op, info));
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

/// Require the original receiver, the result of this exact lookup, and a primary-vtable call.
fn dispatch_slot(op: &Instruction, registers: &VtableCallTracker, site: InstructionSite) -> Option<u64> {
    if !op.is_call_near_indirect()
        || !matches!(registers.origin(Register::RDX), Some(ValueOrigin::CallReturn { site: origin, .. }) if *origin == site)
        || registers.origin(Register::RCX) != Some(&ValueOrigin::EntryRegister(Register::RCX))
    {
        return None;
    }
    let offset = match op.op0_kind() {
        OpKind::Register => match registers.origin(op.op0_register())? {
            ValueOrigin::FieldLoad { base, byte_offset } if primary_table(base) => *byte_offset,
            _ => return None,
        },
        OpKind::Memory
            if op.memory_index() == Register::None
                && op.segment_prefix() == Register::None
                && registers.origin(op.memory_base()).is_some_and(primary_table) =>
        {
            op.memory_displacement64() as i64
        }
        _ => return None,
    };
    u64::try_from(offset).ok().filter(|slot| slot % 8 == 0)
}

fn primary_table(origin: &ValueOrigin) -> bool {
    matches!(origin, ValueOrigin::FieldLoad { base, byte_offset: 0 } if **base == ValueOrigin::EntryRegister(Register::RCX))
}

#[cfg(test)]
mod tests {
    use super::*;

    use iced_x86::{Decoder, DecoderOptions};
    use test_case::test_case;

    const PASS_RESULT: &[u8] = &[0x48, 0x89, 0xc2]; // mov rdx, rax
    const RESTORE_THIS: &[u8] = &[0x48, 0x89, 0xf1]; // mov rcx, rsi
    const OTHER_CALL: &[u8] = &[0xe8, 0, 0, 0, 0];

    #[test_case(&[PASS_RESULT, RESTORE_THIS], Some(24); "passes lookup result on original receiver")]
    #[test_case(&[OTHER_CALL, PASS_RESULT, RESTORE_THIS], None; "result from another call")]
    #[test_case(&[PASS_RESULT], None; "receiver not restored")]
    fn dispatch_slot_checks_lookup_and_receiver(arguments: &[&[u8]], expected: Option<u64>) {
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
        let dispatch = Decoder::new(64, &[0xff, 0xd3], DecoderOptions::NONE).decode(); // call rbx
        assert_eq!(dispatch_slot(&dispatch, &registers, InstructionSite(10)), expected);
    }
}
