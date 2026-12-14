//! Discover native RPC implementation and validation slots from a reflected Windows x64 exec thunk.
//!
//! UE 4.25 wrappers dispatch through the entry object's primary vtable (`RCX` on Windows x64).
//! A validated wrapper calls `_Validate` before `_Implementation`; callsite order determines the roles.

use binary_bloodhound::{BinaryMatcher, ValueOrigin, VtableCall};
use iced_x86::Register;
use patternsleuth::resolvers::AsyncContext;

/// Image-relative sender entry or discovery error for each requested RPC name.
pub type RpcSenderOffsets = std::collections::HashMap<&'static str, Result<u64, String>>;

/// Address of a reflected exec thunk in the running game. May be zero before validation.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LiveThunkAddress(pub usize);

/// Address of the same thunk in the PatternSleuth image.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageThunkAddress(pub(crate) u64);

/// Byte offsets discovered from calls through the instance's primary vtable in one exec thunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RpcSlots {
    RpcVTableOffset(usize),
    ValidatedRpcVTableOffsets { validator: usize, implementation: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Receiver {
    pub call_offset: u64,
    pub slots: RpcSlots,
}

// The same thunk can serve an ordinary method and an interface with stricter path checks.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct ReceiverScan {
    pub thunk: LiveThunkAddress,
    pub interface_arguments: Option<u8>,
}

pub(super) async fn resolve_receiver_slots(
    ctx: &AsyncContext<'_>,
    ImageThunkAddress(thunk_address): ImageThunkAddress,
    scan: ReceiverScan,
    environment: crate::ExecEnvironment,
) -> Result<Receiver, String> {
    let root = BinaryMatcher::address(thunk_address)
        .root_functions()
        .filter(|root| root.start == thunk_address)
        .ensure_one();
    if let Some(arguments) = scan.interface_arguments {
        let entry = root.resolve(ctx).await.map_err(|error| error.to_string())?;
        let call = environment.interface_call(ctx, &entry.value, scan.thunk, arguments)?;
        return receiver_slots(scan.thunk.0 as u64, std::iter::once(&call));
    }
    // vtable_calls emits this function's callsites in instruction-address order.
    let calls = root
        .vtable_calls()
        .resolve(ctx)
        .await
        .map_err(|error| error.to_string())?;
    receiver_slots(thunk_address, calls.iter().map(|call| call.value.as_ref()))
}

pub(super) fn is_entry_receiver(call: &VtableCall) -> bool {
    call.vptr_byte_offset == 0 && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX)
}

fn receiver_slots<'a>(thunk: u64, calls: impl Iterator<Item = &'a VtableCall>) -> Result<Receiver, String> {
    let mut calls = calls.filter(|call| is_entry_receiver(call));
    let first = calls.next().ok_or("No calls through the instance's primary vtable")?;
    let slots = if let Some(second) = calls.next() {
        if calls.next().is_some() {
            return Err("More than two calls through the instance's primary vtable".into());
        }
        if first.slot_byte_offset == second.slot_byte_offset {
            return Err("Validator and implementation callsites use the same slot".into());
        }
        RpcSlots::ValidatedRpcVTableOffsets {
            validator: first.slot_byte_offset,
            implementation: second.slot_byte_offset,
        }
    } else {
        RpcSlots::RpcVTableOffset(first.slot_byte_offset)
    };
    Ok(Receiver {
        call_offset: first.site.0.checked_sub(thunk).ok_or("Receiver call precedes thunk")?,
        slots,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use binary_bloodhound::InstructionSite;
    use test_case::test_case;

    fn call(receiver: Register, vptr: i64, slot: usize) -> VtableCall {
        VtableCall {
            site: InstructionSite(0),
            object_instance_origin: ValueOrigin::EntryRegister(receiver),
            vptr_byte_offset: vptr,
            slot_byte_offset: slot,
        }
    }

    #[test]
    fn only_the_entry_receivers_primary_table_counts() {
        let calls = [
            call(Register::RDX, 0, 8),
            call(Register::RCX, 8, 16),
            call(Register::RCX, 0, 24),
        ];
        assert_eq!(
            receiver_slots(0, calls.iter()).unwrap().slots,
            RpcSlots::RpcVTableOffset(24)
        );
    }

    #[test]
    fn validated_roles_follow_call_order_not_slot_order() {
        let calls = [call(Register::RCX, 0, 48), call(Register::RCX, 0, 24)];
        assert_eq!(
            receiver_slots(0, calls.iter()).map(|receiver| receiver.slots),
            Ok(RpcSlots::ValidatedRpcVTableOffsets {
                validator: 48,
                implementation: 24
            })
        );
    }

    #[test_case(&[]; "no calls")]
    #[test_case(&[24, 24]; "same slot twice")]
    #[test_case(&[8, 16, 24]; "three calls")]
    fn rejects_unsupported_slots(slots: &[usize]) {
        let calls: Vec<_> = slots.iter().map(|&slot| call(Register::RCX, 0, slot)).collect();
        assert!(receiver_slots(0, calls.iter()).is_err());
    }
}
