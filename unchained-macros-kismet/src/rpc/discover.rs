//! Discover native RPC implementation and validation slots from a reflected Windows x64 exec thunk.
//!
//! UE 4.25 generates an exec wrapper for each RPC. On Windows x64, `RCX` points
//! to the receiving object at wrapper entry. The wrapper calls `_Implementation`
//! through that object's primary vtable. For a `WithValidation` RPC, it first
//! calls `_Validate` through the same vtable and calls `_Implementation` only
//! if validation succeeds.
//!
//! We identify the methods by filtering vtable calls to that entry object and
//! ordering their callsites by address. An ordinary wrapper has one matching
//! callsite (`_Implementation`); a `WithValidation` wrapper has two, with
//! `_Validate` before `_Implementation`.
//!
//! Results are byte offsets in the receiver's primary vtable, not function addresses.

use binary_bloodhound::{BinaryMatcher, ValueOrigin};
use iced_x86::Register;
use patternsleuth::{
    image::Image,
    resolvers::{eval, AsyncContext},
};

/// The single receiver dispatch in an RPC without validation.
#[derive(Debug, PartialEq, Eq)]
pub struct RpcImplementation {
    /// Primary-vtable byte offset of the native implementation.
    pub implementation: usize,
}

/// The pair of receiver dispatches in an RPC with validation.
#[derive(Debug, PartialEq, Eq)]
pub struct ValidatedRpcImplementation {
    /// Primary-vtable byte offset called only on validation success.
    pub implementation: usize,
    /// Primary-vtable byte offset of the boolean validator.
    pub validator: usize,
}

impl RpcImplementation {
    /// Find the implementation slot in one complete exec thunk starting at `thunk_address`.
    pub fn discover_rpc_implementation(image: &Image<'_>, thunk_address: u64) -> Result<Self, String> {
        Self::from_slots(&eval(image, |ctx| Box::pin(receiver_slots(ctx, thunk_address)))?)
    }

    pub(crate) fn from_slots(slots: &[usize]) -> Result<Self, String> {
        match slots {
            &[implementation] => Ok(Self { implementation }),
            [_, _] => Err("Expected one primary receiver callsite, found two. This may be a validated RPC; if so, set `with_validation = true` in `#[kismet_rpc]`.".into()),
            slots => Err(format!("Expected one primary receiver callsite, found {}", slots.len())),
        }
    }
}

impl ValidatedRpcImplementation {
    /// Find exactly two distinct slots in generated wrapper order: validator, then implementation.
    pub fn discover_validated_rpc_implementation(image: &Image<'_>, thunk_address: u64) -> Result<Self, String> {
        Self::from_slots(&eval(image, |ctx| Box::pin(receiver_slots(ctx, thunk_address)))?)
    }

    pub(crate) fn from_slots(slots: &[usize]) -> Result<Self, String> {
        match slots {
            &[validator, implementation] if validator != implementation => Ok(Self {
                implementation,
                validator,
            }),
            [_, _] => Err("Validator and implementation callsites use the same slot".into()),
            slots => Err(format!(
                "Expected two primary receiver callsites, found {}",
                slots.len()
            )),
        }
    }
}

/// Evaluate all unique thunks in one context; keep failures keyed to their live binding addresses.
pub(crate) fn discover_receiver_slots(
    image: &Image<'_>,
    thunks: std::collections::BTreeMap<usize, u64>,
) -> std::collections::HashMap<usize, Result<Vec<usize>, String>> {
    eval(image, |ctx| {
        Box::pin(async move {
            let mut results = std::collections::HashMap::new();
            for (thunk, image_address) in thunks {
                results.insert(thunk, receiver_slots(ctx, image_address).await);
            }
            results
        })
    })
}

pub(crate) async fn receiver_slots(ctx: &AsyncContext<'_>, thunk_address: u64) -> Result<Vec<usize>, String> {
    // vtable_calls emits this function's callsites in instruction-address order.
    let calls = BinaryMatcher::address(thunk_address)
        .root_functions()
        .filter(|root| root.start == thunk_address && root.size() <= 16 * 1024)
        .ensure_one()
        .sub(BinaryMatcher::address(thunk_address).vtable_calls())
        .filter(|call| {
            call.vptr_byte_offset == 0 && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX)
        })
        .resolve(ctx)
        .await
        .map_err(|error| error.to_string())?;
    Ok(calls.iter().map(|call| call.slot_byte_offset).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn batch_keeps_an_invalid_root_from_masking_a_valid_result() {
        let bytes = wrapper(&[24]);
        let results = discover_receiver_slots(&fixture(&bytes), [(0x9000, 0x1000), (0x9001, 0x1001)].into());
        assert_eq!(results[&0x9000], Ok(vec![24]));
        assert!(results[&0x9001].is_err());
    }

    #[test]
    fn validated_roles_follow_callsite_order_not_slot_order() {
        assert_eq!(
            ValidatedRpcImplementation::discover_validated_rpc_implementation(&fixture(&wrapper(&[48, 24])), 0x1000),
            Ok(ValidatedRpcImplementation {
                validator: 48,
                implementation: 24
            })
        );
    }

    #[test]
    fn validated_roles_require_two_distinct_slots() {
        for slots in [&[24][..], &[24, 24], &[24, 32, 40]] {
            assert!(ValidatedRpcImplementation::discover_validated_rpc_implementation(
                &fixture(&wrapper(slots)),
                0x1000
            )
            .is_err());
        }
    }

    #[test]
    fn ordinary_binding_requires_one_receiver_callsite() {
        for slots in [&[][..], &[24, 32]] {
            assert!(RpcImplementation::discover_rpc_implementation(&fixture(&wrapper(slots)), 0x1000).is_err());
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
        assert_eq!(
            RpcImplementation::discover_rpc_implementation(&fixture(&bytes), 0x1000),
            Ok(RpcImplementation { implementation: 24 })
        );
    }
}
