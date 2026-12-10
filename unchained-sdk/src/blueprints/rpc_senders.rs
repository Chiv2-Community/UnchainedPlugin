//! Intersect callers of FindFunctionChecked, readers of an RPC's FName, and callers of the ProcessEvent slot.
use binary_bloodhound::{BinaryMatcher, Control, FunctionEntry, HasAddress, ValueOrigin};
use iced_x86::{Mnemonic, OpKind, Register};
use patternsleuth::{
    image::Image,
    resolvers::{ensure_one, eval, Result},
    MemoryTrait,
};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy)]
struct NamedSenderCandidate {
    function: FunctionEntry,
    rpc_name: &'static str,
}

impl HasAddress for NamedSenderCandidate {
    fn address(&self) -> u64 {
        self.function.start
    }
}

/// Find each RPC's native sender wrapper and return its entry RVA relative to the image base.
pub(super) fn find_rpc_sender_rvas(
    image: &Image<'_>,
    rpc_names_by_packed_fname: HashMap<u64, &'static str>,
    find_function_checked_image_address: u64,
    uobject_vtable_image_address: u64,
    process_event_runtime_address: u64,
) -> Result<HashMap<&'static str, std::result::Result<u64, String>>> {
    eval(image, |ctx| {
        Box::pin(async move {
            let process_event_calls = BinaryMatcher::address(find_function_checked_image_address)
                .callers()
                .root_functions()
                .disassemble()
                .expand(|instructions| {
                    instructions
                        .iter()
                        .filter(|op| {
                            op.mnemonic() == Mnemonic::Mov
                                && op.op0_register().is_gpr64()
                                && op.op1_kind() == OpKind::Memory
                                && op.is_ip_rel_memory_operand()
                        })
                        .filter_map(|op| image.memory.u64_le(op.ip_rel_memory_address()).ok())
                        .filter_map(|fname| rpc_names_by_packed_fname.get(&fname).copied())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .map(|rpc_name| NamedSenderCandidate {
                            function: *instructions.parent().value,
                            rpc_name,
                        })
                        .collect()
                })
                // callers() includes tail jumps; require a reachable direct call inside the candidate.
                .walk_disassembly(
                    |candidate| *candidate.value,
                    |candidate, op| {
                        let bounds = candidate.function.start..candidate.function.end;
                        if !bounds.contains(&op.ip()) || op.next_ip() > bounds.end {
                            return Ok(Control::Break);
                        }
                        if op.is_call_near() && op.near_branch_target() == find_function_checked_image_address {
                            return Ok(Control::Return(candidate));
                        }
                        Ok(Control::Continue(candidate))
                    },
                )
                .vtable_calls()
                .filter(|call| {
                    call.vptr_byte_offset == 0
                        && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX)
                        && uobject_vtable_image_address
                            .checked_add(call.slot_byte_offset as u64)
                            .and_then(|entry| image.memory.u64_le(entry).ok())
                            == Some(process_event_runtime_address)
                })
                .resolve(ctx)
                .await?;
            let mut sender_entries_by_rpc = HashMap::<_, BTreeSet<_>>::new();
            for call in process_event_calls {
                let candidate = call.parent();
                sender_entries_by_rpc
                    .entry(candidate.rpc_name)
                    .or_default()
                    .insert(candidate.function.start);
            }
            Ok(rpc_names_by_packed_fname
                .into_values()
                .map(|rpc_name| {
                    let sender_entries = sender_entries_by_rpc.remove(rpc_name).unwrap_or_default();
                    let sender_rva = ensure_one(sender_entries)
                        .map_err(|e| format!("RPC wrapper for {rpc_name}: {e}"))
                        .and_then(|start| {
                            start
                                .checked_sub(image.base_address)
                                .ok_or_else(|| "Invalid sender RVA".to_owned())
                        });
                    (rpc_name, sender_rva)
                })
                .collect())
        })
    })
}
