//! Intersect callers of FindFunctionChecked, readers of an RPC's FName, and callers of the ProcessEvent slot.
use binary_bloodhound::{BinaryMatcher, CallerOpcode, HasAddress, ValueOrigin};
use iced_x86::{Code, Register};
use patternsleuth::{
    image::Image,
    resolvers::{ensure_one, eval, Result},
    MemoryTrait,
};
use std::collections::{BTreeSet, HashMap};

struct NamedSenderCandidate {
    function_entry: u64,
    rpc_names: BTreeSet<&'static str>,
}

impl HasAddress for NamedSenderCandidate {
    fn address(&self) -> u64 {
        self.function_entry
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
    let process_event_calls = BinaryMatcher::address(find_function_checked_image_address)
        .callers_via([CallerOpcode::CallRel32])
        .root_functions()
        .disassemble()
        .map_filter(|instructions| {
            let rpc_names: BTreeSet<_> = instructions
                .iter()
                .filter(|op| op.code() == Code::Mov_r64_rm64 && op.is_ip_rel_memory_operand())
                .filter_map(|op| image.memory.u64_le(op.ip_rel_memory_address()).ok())
                .filter_map(|fname| rpc_names_by_packed_fname.get(&fname).copied())
                .collect();
            (!rpc_names.is_empty()).then(|| NamedSenderCandidate {
                function_entry: instructions.parent().start,
                rpc_names,
            })
        })
        .vtable_calls()
        .filter(|call| {
            call.vptr_byte_offset == 0
                && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX)
                && uobject_vtable_image_address
                    .checked_add(call.slot_byte_offset as u64)
                    .and_then(|entry| image.memory.u64_le(entry).ok())
                    == Some(process_event_runtime_address)
        });
    let mut sender_entries_by_rpc = HashMap::<_, Vec<_>>::new();
    for call in eval(image, |ctx| Box::pin(process_event_calls.resolve(ctx)))? {
        let candidate = call.parent();
        for &rpc_name in &candidate.rpc_names {
            sender_entries_by_rpc
                .entry(rpc_name)
                .or_default()
                .push(candidate.function_entry);
        }
    }
    Ok(rpc_names_by_packed_fname
        .values()
        .map(|&rpc_name| {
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
}
