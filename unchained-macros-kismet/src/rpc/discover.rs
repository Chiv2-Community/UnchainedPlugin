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
    /// Find the implementation slot in one complete exec thunk starting at `thunk`.
    pub fn discover_rpc_implementation(bytes: &[u8], thunk: usize) -> Result<Self, String> {
        match receiver_slots(bytes, thunk)?.as_slice() {
            &[implementation] => Ok(Self { implementation }),
            slots => Err(format!("Expected one primary receiver callsite, found {}", slots.len())),
        }
    }
}

impl ValidatedRpcImplementation {
    /// Find exactly two distinct slots in generated wrapper order: validator, then implementation.
    pub fn discover_validated_rpc_implementation(bytes: &[u8], thunk: usize) -> Result<Self, String> {
        match receiver_slots(bytes, thunk)?.as_slice() {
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

fn receiver_slots(bytes: &[u8], thunk: usize) -> Result<Vec<usize>, String> {
    let start = thunk as u64;
    let image = function_image(bytes, start)?;
    patternsleuth::resolvers::eval(&image, |ctx| {
        Box::pin(async move {
            // vtable_calls emits this function's callsites in instruction-address order.
            BinaryMatcher::address(start)
                .vtable_calls()
                .filter(|call| {
                    call.vptr_byte_offset == 0
                        && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX)
                })
                .resolve(ctx)
                .await
                .map(|calls| calls.into_iter().map(|call| call.slot_byte_offset).collect())
        })
    })
    .map_err(|error| error.to_string())
}

/// Supply the walker's PE root lookup with one runtime function covering the verified bytes.
fn function_image(bytes: &[u8], start: u64) -> Result<patternsleuth::image::Image<'_>, String> {
    use object::SectionKind;
    use patternsleuth::{
        image::{pe::PEImage, Image, ImageType},
        Memory, NamedMemorySection,
    };
    if bytes.is_empty() || bytes.len() > 16 * 1024 {
        return Err("Expected a bounded virtual exec thunk".into());
    }
    let size = bytes.len() as u32;
    start
        .checked_add(u64::from(size) + 16)
        .ok_or("Function range overflow")?;
    let end = start + u64::from(size);
    let pdata: Vec<_> = [0, size, size + 12].into_iter().flat_map(u32::to_le_bytes).collect();
    let sections = vec![
        NamedMemorySection::new(".text".into(), start, SectionKind::Text, bytes),
        NamedMemorySection::new(".pdata".into(), end, SectionKind::ReadOnlyData, pdata),
        NamedMemorySection::new(".xdata".into(), end + 12, SectionKind::ReadOnlyData, &[1, 0, 0, 0][..]),
    ];
    Ok(Image::from_memory(
        start,
        Memory::from_sections(sections),
        ImageType::PEImage(PEImage {
            exception_directory_range: end..end + 12,
            exception_children_cache: Default::default(),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrapper(slots: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0x48, 0x89, 0xce]; // mov rsi,rcx: preserve this across calls
        for &slot in slots {
            bytes.extend_from_slice(&[0x48, 0x89, 0xf1, 0x48, 0x8b, 0x06, 0xff, 0x50, slot]);
        }
        bytes.push(0xc3);
        bytes
    }

    #[test]
    fn validated_roles_follow_callsite_order_not_slot_order() {
        assert_eq!(
            ValidatedRpcImplementation::discover_validated_rpc_implementation(&wrapper(&[48, 24]), 0x1000),
            Ok(ValidatedRpcImplementation {
                validator: 48,
                implementation: 24
            })
        );
    }

    #[test]
    fn validated_roles_require_two_distinct_slots() {
        for slots in [&[24][..], &[24, 24], &[24, 32, 40]] {
            assert!(
                ValidatedRpcImplementation::discover_validated_rpc_implementation(&wrapper(slots), 0x1000).is_err()
            );
        }
    }

    #[test]
    fn ordinary_binding_requires_one_receiver_callsite() {
        for slots in [&[][..], &[24, 32]] {
            assert!(RpcImplementation::discover_rpc_implementation(&wrapper(slots), 0x1000).is_err());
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
            RpcImplementation::discover_rpc_implementation(&bytes, 0x1000),
            Ok(RpcImplementation { implementation: 24 })
        );
    }
}
