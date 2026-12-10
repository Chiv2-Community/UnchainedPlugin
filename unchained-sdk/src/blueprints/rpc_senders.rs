//! Recognize `this->ProcessEvent(this->FindFunctionChecked(NAME_Member), params)` in UHT wrappers.
use binary_bloodhound::{Address, BinaryMatcher, InstructionSite, ValueOrigin, VtableCallTracker};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, OpKind, Register};
use patternsleuth::{
    resolvers::{AsyncContext, Result},
    MemoryTrait,
};
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) async fn discover(
    ctx: &AsyncContext<'_>,
    names: HashMap<u64, &'static str>,
    lookup: u64,
    object_table: u64,
    process_event: u64,
) -> Result<HashMap<&'static str, std::result::Result<u64, String>>> {
    let callers: BTreeSet<_> = BinaryMatcher::address(lookup)
        .callers()
        .root_functions()
        .resolve(ctx)
        .await?
        .into_iter()
        .map(|root| (root.start, root.end))
        .collect();
    let mut matches = HashMap::<_, BTreeSet<_>>::new();
    for (start, mut end) in callers {
        // MSVC can split a single wrapper into contiguous chained unwind entries.
        while ctx
            .image()
            .get_root_function(end)?
            .is_some_and(|root| root.range.start == start)
        {
            end = ctx
                .image()
                .get_function(end)?
                .expect("root has a function entry")
                .range
                .end;
        }
        let bytes = ctx.image().memory.range(start..end)?;
        let mut paths = vec![(start, VtableCallTracker::default(), None)];
        let mut visited = HashSet::new();
        let mut info = InstructionInfoFactory::new();
        while let Some((ip, mut registers, mut found)) = paths.pop() {
            if !(start..end).contains(&ip) {
                continue;
            }
            let decoder = Decoder::with_ip(64, &bytes[(ip - start) as usize..], ip, DecoderOptions::NONE);
            for op in decoder {
                if op.is_invalid() || !visited.insert(op.ip()) {
                    break;
                }
                let this = registers.origin(Register::RCX) == Some(&ValueOrigin::EntryRegister(Register::RCX));
                let argument = registers.origin(Register::RDX);
                if this && op.is_call_near() && op.near_branch_target() == lookup {
                    found = match argument {
                        Some(ValueOrigin::GlobalLoad { slot }) => ctx
                            .image()
                            .memory
                            .u64_le(slot.0)
                            .ok()
                            .and_then(|value| names.get(&value).copied())
                            .map(|member| (member, InstructionSite(op.ip()))),
                        _ => None,
                    };
                }
                if let Some((member, site)) = found {
                    // Read the slot on UObject: controller subclasses can override ProcessEvent.
                    let target = dispatch_slot(&op, &registers, site, lookup)
                        .and_then(|slot| object_table.checked_add(slot))
                        .and_then(|entry| ctx.image().memory.u64_le(entry).ok());
                    if target == Some(process_event) {
                        matches.entry(member).or_default().insert(start);
                        break;
                    }
                }
                registers.observe(&op, &mut info);
                match op.flow_control() {
                    FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall => (),
                    FlowControl::ConditionalBranch => paths.push((op.near_branch_target(), registers.clone(), found)),
                    FlowControl::UnconditionalBranch => {
                        paths.push((op.near_branch_target(), registers, found));
                        break;
                    }
                    _ => break,
                }
            }
        }
    }
    Ok(names
        .into_values()
        .map(|member| {
            let roots = matches.remove(member).unwrap_or_default();
            let offset = match roots.len() {
                1 => roots
                    .first()
                    .unwrap()
                    .checked_sub(ctx.image().base_address)
                    .ok_or_else(|| "Invalid sender RVA".to_owned()),
                count => Err(format!(
                    "Expected one FindFunctionChecked/ProcessEvent wrapper for {member}, found {count}"
                )),
            };
            (member, offset)
        })
        .collect())
}

/// Require the original receiver, the result of this exact lookup, and a primary-vtable call.
fn dispatch_slot(op: &Instruction, registers: &VtableCallTracker, site: InstructionSite, lookup: u64) -> Option<u64> {
    let result = ValueOrigin::CallReturn {
        site,
        target: Some(Address(lookup)),
    };
    if !op.is_call_near_indirect()
        || registers.origin(Register::RDX) != Some(&result)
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

    #[test]
    fn dispatch_requires_lookup_result_and_original_receiver() {
        let prefix = [
            0x48, 0x89, 0xce, // mov rsi, rcx
            0x48, 0x8b, 0x01, // mov rax, [rcx]
            0x48, 0x8b, 0x58, 0x18, // mov rbx, [rax+24]
            0xe8, 0, 0, 0, 0, // call lookup
        ];
        let check = |arguments: &[u8]| {
            let bytes = [&prefix[..], arguments, &[0xff, 0xd3]].concat(); // call rbx
            let mut registers = VtableCallTracker::default();
            let mut info = InstructionInfoFactory::new();
            for op in Decoder::with_ip(64, &bytes, 0x1000, DecoderOptions::NONE) {
                if op.is_call_near_indirect() {
                    return dispatch_slot(&op, &registers, InstructionSite(0x100a), 0x100f);
                }
                registers.observe(&op, &mut info);
            }
            panic!("missing test dispatch");
        };
        // mov rdx, rax; mov rcx, rsi
        assert_eq!(check(&[0x48, 0x89, 0xc2, 0x48, 0x89, 0xf1]), Some(24));
        assert_eq!(check(&[0x48, 0x89, 0xf1]), None);
        assert_eq!(check(&[0x48, 0x89, 0xc2]), None);
        // A later call's result must not stand in for the lookup.
        assert_eq!(check(&[0xe8, 0, 0, 0, 0, 0x48, 0x89, 0xc2, 0x48, 0x89, 0xf1]), None);
    }
}
