//! Discover native RPC implementation and validation slots from a reflected Windows x64 exec thunk.
//!
//! UE 4.25 wrappers dispatch through the entry object's primary vtable (`RCX` on Windows x64).
//! A validated wrapper calls `_Validate` before `_Implementation`; callsite order determines the roles.

use binary_bloodhound::{BinaryMatcher, ValueOrigin};
use iced_x86::Register;
use patternsleuth::resolvers::AsyncContext;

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

/// Evaluate all unique thunks in one context; keep failures keyed to their live binding addresses.
pub(crate) async fn resolve_thunks(
    ctx: &AsyncContext<'_>,
    thunks: std::collections::BTreeMap<LiveThunkAddress, ImageThunkAddress>,
) -> std::collections::HashMap<LiveThunkAddress, Result<RpcSlots, String>> {
    let mut results = std::collections::HashMap::new();
    for (thunk, image_address) in thunks {
        results.insert(thunk, resolve_receiver_slots(ctx, image_address).await);
    }
    results
}

async fn resolve_receiver_slots(
    ctx: &AsyncContext<'_>,
    ImageThunkAddress(thunk_address): ImageThunkAddress,
) -> Result<RpcSlots, String> {
    // vtable_calls emits this function's callsites in instruction-address order.
    let calls = BinaryMatcher::address(thunk_address)
        .root_functions()
        .filter(|root| root.start == thunk_address)
        .ensure_one()
        .sub(BinaryMatcher::address(thunk_address).vtable_calls())
        .filter(|call| {
            call.vptr_byte_offset == 0 && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX)
        })
        .resolve(ctx)
        .await
        .map_err(|error| error.to_string())?;
    match calls.as_slice() {
        [implementation] => Ok(RpcSlots::RpcVTableOffset(implementation.slot_byte_offset)),
        [validator, implementation] if validator.slot_byte_offset != implementation.slot_byte_offset => {
            Ok(RpcSlots::ValidatedRpcVTableOffsets {
                validator: validator.slot_byte_offset,
                implementation: implementation.slot_byte_offset,
            })
        }
        [_, _] => Err("Validator and implementation callsites use the same slot".into()),
        _ => Err(format!(
            "Expected one or two calls through the instance's primary vtable, found {}",
            calls.len()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use patternsleuth::{image::Image, resolvers::eval};

    fn fixture(bytes: &[u8]) -> Image<'_> {
        use object::SectionKind;
        use patternsleuth::{
            image::{pe::PEImage, ImageType},
            Memory, NamedMemorySection,
        };
        let start = 0x1000;
        let size = bytes.len() as u32;
        let end = start + u64::from(size);
        let pdata: Vec<_> = [0, size, size + 12].into_iter().flat_map(u32::to_le_bytes).collect();
        Image::from_memory(
            start,
            Memory::from_sections(vec![
                NamedMemorySection::new(".text".into(), start, SectionKind::Text, bytes),
                NamedMemorySection::new(".pdata".into(), end, SectionKind::ReadOnlyData, pdata),
                NamedMemorySection::new(".xdata".into(), end + 12, SectionKind::ReadOnlyData, &[1, 0, 0, 0][..]),
            ]),
            ImageType::PEImage(PEImage {
                exception_directory_range: end..end + 12,
                exception_children_cache: Default::default(),
            }),
        )
    }
    fn wrapper(slots: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x48, 0x89, 0xce]; // mov rsi,rcx: preserve this across calls
        for &slot in slots {
            bytes.extend_from_slice(&[0x48, 0x89, 0xf1, 0x48, 0x8b, 0x06, 0xff, 0x50, slot]);
        }
        bytes.push(0xc3);
        bytes
    }

    #[test]
    fn batch_resolves_validated_slots_in_call_order_and_rejects_an_interior_address() {
        let bytes = wrapper(&[48, 24]);
        let results = eval(&fixture(&bytes), |ctx| {
            Box::pin(resolve_thunks(
                ctx,
                [
                    (LiveThunkAddress(0x9000), ImageThunkAddress(0x1000)),
                    (LiveThunkAddress(0x9001), ImageThunkAddress(0x1001)),
                ]
                .into(),
            ))
        });
        assert_eq!(
            results[&LiveThunkAddress(0x9000)],
            Ok(RpcSlots::ValidatedRpcVTableOffsets {
                validator: 48,
                implementation: 24
            })
        );
        assert!(results[&LiveThunkAddress(0x9001)].is_err());
    }

    #[test]
    fn ambiguous_thunks_are_rejected() {
        for offsets in [&[][..], &[24, 24], &[24, 32, 40]] {
            let bytes = wrapper(offsets);
            assert!(eval(&fixture(&bytes), |ctx| Box::pin(resolve_receiver_slots(
                ctx,
                ImageThunkAddress(0x1000)
            )))
            .is_err());
        }
    }

    #[test]
    fn only_the_entry_receivers_primary_table_counts() {
        let mut bytes = vec![
            0x48, 0x89, 0xce, // preserve this in RSI
            0x48, 0x89, 0xd1, 0x48, 0x8b, 0x01, 0xff, 0x50, 8, // call on entry RDX
            0x48, 0x89, 0xf1, 0x48, 0x8b, 0x46, 8, 0xff, 0x50, 16, // secondary table on this
        ];
        bytes.extend_from_slice(&wrapper(&[24])[3..]);
        let slots = eval(&fixture(&bytes), |ctx| {
            Box::pin(resolve_receiver_slots(ctx, ImageThunkAddress(0x1000)))
        });
        assert_eq!(slots, Ok(RpcSlots::RpcVTableOffset(24)));
    }
}
