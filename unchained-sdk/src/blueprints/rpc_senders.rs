//! Intersect callers of FindFunctionChecked, readers of an RPC's FName, and callers of the ProcessEvent slot.
use binary_bloodhound::{BinaryMatcher, ValueOrigin};
use iced_x86::{Mnemonic, OpKind, Register};
use patternsleuth::{
    image::Image,
    resolvers::{ensure_one, eval, Result},
    MemoryTrait,
};
use std::collections::{BTreeSet, HashMap};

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
            let find_function_checked_caller_entries: BTreeSet<_> =
                BinaryMatcher::address(find_function_checked_image_address)
                    .callers()
                    .root_functions()
                    .resolve(ctx)
                    .await?
                    .iter()
                    .map(|function| function.start)
                    .collect();
            let mut fname_readers_by_rpc = HashMap::<_, BTreeSet<_>>::new();
            for caller_entry in find_function_checked_caller_entries {
                let instructions = BinaryMatcher::address(caller_entry)
                    .root_functions()
                    .ensure_one()
                    .disassemble()
                    .resolve(ctx)
                    .await?;
                // callers() includes tail jumps; a sender calls FindFunctionChecked directly.
                if !instructions
                    .iter()
                    .any(|op| op.is_call_near() && op.near_branch_target() == find_function_checked_image_address)
                {
                    continue;
                }
                for op in instructions.iter().filter(|op| {
                    op.mnemonic() == Mnemonic::Mov
                        && op.op0_register().is_gpr64()
                        && op.op1_kind() == OpKind::Memory
                        && op.is_ip_rel_memory_operand()
                }) {
                    if let Ok(packed_fname) = image.memory.u64_le(op.ip_rel_memory_address()) {
                        if let Some(&rpc_name) = rpc_names_by_packed_fname.get(&packed_fname) {
                            fname_readers_by_rpc.entry(rpc_name).or_default().insert(caller_entry);
                        }
                    }
                }
            }
            let sender_candidates: BTreeSet<_> = fname_readers_by_rpc.values().flatten().copied().collect();
            let process_event_callers: BTreeSet<_> =
                BinaryMatcher::candidates(sender_candidates.into_iter().collect::<Vec<_>>())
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
                    .await?
                    .iter()
                    .map(|call| *call.parent().value)
                    .collect();
            Ok(rpc_names_by_packed_fname
                .into_values()
                .map(|rpc_name| {
                    let fname_readers = fname_readers_by_rpc.remove(rpc_name).unwrap_or_default();
                    let sender_rva = ensure_one(fname_readers.intersection(&process_event_callers).copied())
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
