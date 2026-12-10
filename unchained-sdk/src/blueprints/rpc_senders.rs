//! Intersect callers of FindFunctionChecked, readers of an RPC's FName, and callers of the ProcessEvent slot.
use binary_bloodhound::{BinaryMatcher, ValueOrigin};
use iced_x86::{Mnemonic, OpKind, Register};
use patternsleuth::{
    image::Image,
    resolvers::{ensure_one, eval, Result},
    MemoryTrait,
};
use std::collections::{BTreeSet, HashMap};

pub(super) fn discover(
    image: &Image<'_>,
    names: HashMap<u64, &'static str>,
    lookup: u64,
    object_table: u64,
    process_event: u64,
) -> Result<HashMap<&'static str, std::result::Result<u64, String>>> {
    eval(image, |ctx| {
        Box::pin(async move {
            let callers = BinaryMatcher::address(lookup)
                .callers()
                .root_functions()
                .resolve(ctx)
                .await?;
            let roots: BTreeSet<_> = callers.iter().map(|root| root.start).collect();
            let mut readers = HashMap::<_, BTreeSet<_>>::new();
            for root in roots {
                let code = BinaryMatcher::address(root)
                    .root_functions()
                    .ensure_one()
                    .disassemble()
                    .resolve(ctx)
                    .await?;
                // callers() also finds tail jumps. Require a decoded direct call to the bound lookup.
                if !code
                    .iter()
                    .any(|op| op.is_call_near() && op.near_branch_target() == lookup)
                {
                    continue;
                }
                for op in code.iter().filter(|op| {
                    op.mnemonic() == Mnemonic::Mov
                        && op.op0_register().is_gpr64()
                        && op.op1_kind() == OpKind::Memory
                        && op.is_ip_rel_memory_operand()
                }) {
                    if let Ok(value) = image.memory.u64_le(op.ip_rel_memory_address()) {
                        if let Some(&member) = names.get(&value) {
                            readers.entry(member).or_default().insert(root);
                        }
                    }
                }
            }
            let candidates: BTreeSet<_> = readers.values().flatten().copied().collect();
            let dispatch: BTreeSet<_> = BinaryMatcher::candidates(candidates.into_iter().collect::<Vec<_>>())
                .vtable_calls()
                .filter(|call| {
                    call.vptr_byte_offset == 0
                        && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX)
                        && object_table
                            .checked_add(call.slot_byte_offset as u64)
                            .and_then(|entry| image.memory.u64_le(entry).ok())
                            == Some(process_event)
                })
                .resolve(ctx)
                .await?
                .iter()
                .map(|call| *call.parent().value)
                .collect();
            Ok(names
                .into_values()
                .map(|member| {
                    let roots = readers.remove(member).unwrap_or_default();
                    let offset = ensure_one(roots.intersection(&dispatch).copied())
                        .map_err(|e| format!("RPC wrapper for {member}: {e}"))
                        .and_then(|start| {
                            start
                                .checked_sub(image.base_address)
                                .ok_or_else(|| "Invalid sender RVA".to_owned())
                        });
                    (member, offset)
                })
                .collect())
        })
    })
}
