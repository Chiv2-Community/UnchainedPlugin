//! Discover native RPC implementation and validation slots from a reflected Windows x64 exec thunk.
//!
//! The caller supplies the thunk bytes and their load address. BinaryBloodhound walks the
//! reachable instructions without following calls into other functions. At entry `RCX` holds
//! the receiver. The visitor tracks copies of that pointer and loads of its primary vtable;
//! `call [table + offset]` is a candidate only when `RCX` still identifies the receiver.
//! Calls invalidate volatile registers. No Kismet frame is read or executed.
//!
//! For a validated RPC the first receiver call must be followed by `test al, al` and a
//! conditional branch. The false edge may go straight to cleanup; the true edge must call
//! a distinct implementation slot before returning. For an ordinary RPC every returning
//! path must reach the same single implementation call. Paths that join must agree on
//! receiver and dispatch state, even when the walker has already visited the destination.
//! Unsupported control flow, overlapping instructions and ambiguous calls return an error.
//!
//! Results are **byte offsets in the receiver's primary vtable**, not function addresses.
//! The runtime resolver reads the selected slot from the class default object's vtable.

use iced_x86::{FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess, OpKind, Register};
use std::ops::Range;

/// Static discovery for the two supported RPC thunk shapes.
pub struct RpcImplementations;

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

impl RpcImplementations {
    /// Find the implementation slot in one complete exec thunk starting at `thunk`.
    pub fn discover_rpc_implementation(bytes: &[u8], thunk: usize) -> Result<RpcImplementation, String> {
        let (_, implementation) = discover_slots(bytes, thunk, false)?
            .body
            .ok_or("No context dispatch found")?;
        Ok(RpcImplementation { implementation })
    }

    /// Find both slots or fail if the validator does not guard a distinct implementation.
    pub fn discover_validated_rpc_implementation(
        bytes: &[u8],
        thunk: usize,
    ) -> Result<ValidatedRpcImplementation, String> {
        let slots = discover_slots(bytes, thunk, true)?;
        match (slots.validator, slots.body) {
            (Some((_, validator)), Some((_, implementation))) if validator != implementation => {
                Ok(ValidatedRpcImplementation {
                    implementation,
                    validator,
                })
            }
            _ => Err("Expected separate validation and implementation slots".into()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    Unknown,
    Context,
    PrimaryTable,
}

type CallSite = (u64, usize);

#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    registers: [Value; 16],
    phase: Phase,
}

impl State {
    fn value(&self, register: Register) -> Value {
        if register.is_gpr64() {
            self.registers[register.number()]
        } else {
            Value::Unknown
        }
    }

    fn call(&mut self, op: &Instruction) -> Result<Option<CallSite>, String> {
        let call = if op.flow_control() == FlowControl::IndirectCall && self.value(Register::RCX) == Value::Context {
            let offset = op.memory_displacement64();
            if self.phase == Phase::Done
                || op.op0_kind() != OpKind::Memory
                || self.value(op.memory_base()) != Value::PrimaryTable
                || op.memory_index() != Register::None
                || op.segment_prefix() != Register::None
                || offset > i32::MAX as u64
                || offset % 8 != 0
            {
                return Err("Unsupported or ambiguous context dispatch".into());
            }
            Some((op.ip(), offset as usize))
        } else if self.phase != Phase::Done && op.flow_control() == FlowControl::IndirectCall {
            return Err("Unexpected call before context dispatch".into());
        } else {
            None
        };
        for register in [
            Register::RAX,
            Register::RCX,
            Register::RDX,
            Register::R8,
            Register::R9,
            Register::R10,
            Register::R11,
        ] {
            self.registers[register.number()] = Value::Unknown;
        }
        Ok(call)
    }

    fn update(&mut self, op: &Instruction, factory: &mut InstructionInfoFactory) {
        let value = match (op.mnemonic(), op.op1_kind()) {
            (Mnemonic::Mov, OpKind::Register) => self.value(op.op1_register()),
            (Mnemonic::Mov, OpKind::Memory)
                if self.value(op.memory_base()) == Value::Context
                    && op.memory_index() == Register::None
                    && op.memory_displacement64() == 0
                    && op.segment_prefix() == Register::None =>
            {
                Value::PrimaryTable
            }
            _ => Value::Unknown,
        };
        for used in factory.info(op).used_registers() {
            let register = used.register().full_register();
            if register.is_gpr64()
                && matches!(
                    used.access(),
                    OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
                )
            {
                self.registers[register.number()] = Value::Unknown;
            }
        }
        if op.mnemonic() == Mnemonic::Mov && op.op0_kind() == OpKind::Register && op.op0_register().is_gpr64() {
            self.registers[op.op0_register().number()] = value;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    FirstCall,
    TestVerdict,
    BranchOnVerdict,
    Accepted,
    Done,
}

#[derive(Default)]
struct Slots {
    validator: Option<CallSite>,
    body: Option<CallSite>,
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

struct DispatchWalk {
    code: Range<u64>,
    decoded_bytes: Vec<bool>,
    // BinaryBloodhound visits an IP once. Check incoming states even for edges to an already visited IP.
    incoming: std::collections::HashMap<u64, State>,
    slots: Slots,
    validated: bool,
    registers: InstructionInfoFactory,
}

impl DispatchWalk {
    fn edge(&mut self, ip: u64, state: State) -> Result<(), String> {
        if !self.code.contains(&ip) {
            return Err("Virtual exec path leaves the function".into());
        }
        if self.incoming.insert(ip, state).is_some_and(|prior| prior != state) {
            return Err("Inconsistent receiver or dispatch across exec paths".into());
        }
        Ok(())
    }

    fn visit(&mut self, op: &Instruction) -> Result<(), String> {
        let offset = (op.ip() - self.code.start) as usize;
        let bytes = &mut self.decoded_bytes[offset..offset + op.len()];
        if bytes.contains(&true) {
            return Err("Overlapping exec instructions".into());
        }
        bytes.fill(true);
        if matches!(
            op.flow_control(),
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch
        ) && op.near_branch_target() <= op.ip()
        {
            return Err("Backward virtual exec branch".into());
        }
        let mut state = *self.incoming.get(&op.ip()).ok_or("Unexpected exec path")?;
        match state.phase {
            Phase::TestVerdict => {
                if op.mnemonic() != Mnemonic::Test
                    || op.op0_register() != Register::AL
                    || op.op1_register() != Register::AL
                {
                    return Err("Expected test of validator's bool result".into());
                }
                state.phase = Phase::BranchOnVerdict;
            }
            Phase::BranchOnVerdict => {
                let taken = match op.mnemonic() {
                    Mnemonic::Je => Phase::Done,
                    Mnemonic::Jne => Phase::Accepted,
                    _ => return Err("Expected branch on validator's bool result".into()),
                };
                self.edge(op.near_branch_target(), State { phase: taken, ..state })?;
                state.phase = if taken == Phase::Done {
                    Phase::Accepted
                } else {
                    Phase::Done
                };
            }
            _ => match op.flow_control() {
                FlowControl::Return if state.phase == Phase::Done => return Ok(()),
                FlowControl::Return => return Err("Path returns without required context dispatch".into()),
                FlowControl::Call | FlowControl::IndirectCall => {
                    if let Some(site) = state.call(op)? {
                        let slot = if self.validated && state.phase == Phase::FirstCall {
                            state.phase = Phase::TestVerdict;
                            &mut self.slots.validator
                        } else {
                            state.phase = Phase::Done;
                            &mut self.slots.body
                        };
                        if slot.replace(site).is_some_and(|prior| prior != site) {
                            return Err("Paths select different virtual calls".into());
                        }
                    }
                }
                FlowControl::Next => state.update(op, &mut self.registers),
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                    state.update(op, &mut self.registers);
                    self.edge(op.near_branch_target(), state)?;
                    if op.flow_control() == FlowControl::UnconditionalBranch {
                        return Ok(());
                    }
                }
                _ => return Err("Unsupported virtual exec control flow".into()),
            },
        }
        self.edge(op.next_ip(), state)
    }
}

fn discover_slots(bytes: &[u8], thunk: usize, validated: bool) -> Result<Slots, String> {
    use binary_bloodhound::{BinaryMatcher, Control};
    use patternsleuth::resolvers::ResolveError;
    let start = thunk as u64;
    let image = function_image(bytes, start)?;
    let mut entry = State {
        registers: [Value::Unknown; 16],
        phase: Phase::FirstCall,
    };
    entry.registers[Register::RCX.number()] = Value::Context;
    let analysis = std::sync::Mutex::new(DispatchWalk {
        code: start..start + bytes.len() as u64,
        decoded_bytes: vec![false; bytes.len()],
        incoming: [(start, entry)].into(),
        slots: Slots::default(),
        validated,
        registers: InstructionInfoFactory::new(),
    });
    patternsleuth::resolvers::eval(&image, |ctx| {
        Box::pin(async {
            BinaryMatcher::address(start)
                .root_functions()
                .ensure_one()
                .walk_disassembly(
                    |_| (),
                    |(), op| {
                        analysis.lock().unwrap().visit(op).map_err(ResolveError::new_msg)?;
                        Ok(if op.flow_control() == FlowControl::Return {
                            Control::Return(())
                        } else {
                            Control::Continue(())
                        })
                    },
                )
                .resolve(ctx)
                .await
                .map(|_| ())
        })
    })
    .map_err(|error| error.to_string())?;
    Ok(analysis.into_inner().unwrap().slots)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Save the receiver, step one argument, restore this, load its table and call.
    const THUNK: &[u8] = &[
        0x48, 0x89, 0xce, 0xe8, 0xf8, 0x00, 0x00, 0x00, 0x48, 0x89, 0xf1, 0x48, 0x8b, 0x06, 0xff, 0x90, 0x40, 0x14,
        0x00, 0x00, 0xc3,
    ];

    #[test]
    fn reads_the_slot_from_the_context_dispatch() {
        for offset in [0, 0x1440, 0x1458u32] {
            let mut bytes = THUNK.to_vec();
            bytes[16..20].copy_from_slice(&offset.to_le_bytes());
            assert_eq!(
                RpcImplementations::discover_rpc_implementation(&bytes, 0x1000),
                Ok(RpcImplementation {
                    implementation: offset as usize
                })
            );
        }
    }

    #[test]
    fn bounded_disassembly_skips_unreachable_bytes_and_rejects_external_branches() {
        let mut bytes = vec![0xeb, 1, 0x0f]; // jump over an incomplete instruction
        bytes.extend_from_slice(THUNK);
        assert_eq!(
            RpcImplementations::discover_rpc_implementation(&bytes, 0x1000),
            Ok(RpcImplementation { implementation: 0x1440 })
        );
        bytes[1] = 100;
        assert!(RpcImplementations::discover_rpc_implementation(&bytes, 0x1000).is_err());
    }

    #[test]
    fn rejects_a_branch_into_an_instruction_operand() {
        // The taken edge decodes four NOPs inside the fallthrough mov's immediate.
        let mut bytes = vec![0x74, 1, 0xb8, 0x90, 0x90, 0x90, 0x90];
        bytes.extend_from_slice(THUNK);
        assert!(RpcImplementations::discover_rpc_implementation(&bytes, 0x1000)
            .unwrap_err()
            .contains("Overlapping"));
    }

    #[test]
    fn validated_dispatch_requires_the_bool_to_guard_a_distinct_body() {
        let mut bytes = THUNK[..20].to_vec();
        bytes.extend_from_slice(&[0x84, 0xc0, 0x74, 12]); // test al,al; je cleanup
        bytes.extend_from_slice(&THUNK[8..]);
        bytes[32] = 0x48; // second call uses a different slot
        let discover = |bytes: &[u8]| RpcImplementations::discover_validated_rpc_implementation(bytes, 0x1000);
        assert_eq!(
            discover(&bytes),
            Ok(ValidatedRpcImplementation {
                implementation: 0x1448,
                validator: 0x1440
            })
        );
        assert!(RpcImplementations::discover_rpc_implementation(&bytes, 0x1000).is_err());
        for (index, value) in [(21, 0xc9), (22, 0x75), (23, 0), (32, 0x40)] {
            let mut invalid = bytes.clone();
            invalid[index] = value;
            assert!(discover(&invalid).is_err());
        }
        assert!(discover(THUNK).is_err());
    }

    #[test]
    fn alternative_frame_steps_join_at_one_dispatch() {
        let mut bytes = THUNK[..3].to_vec();
        bytes.extend_from_slice(&[
            0x74, 7, // je explicit
            0xe8, 0xf6, 0, 0, 0, // call step
            0xeb, 5, // jmp dispatch
            0xe8, 0xef, 1, 0, 0, // call explicit
        ]);
        bytes.extend_from_slice(&THUNK[8..]);
        assert_eq!(
            RpcImplementations::discover_rpc_implementation(&bytes, 0x1000),
            Ok(RpcImplementation { implementation: 0x1440 })
        );
    }

    #[test]
    fn a_late_edge_cannot_change_the_receiver_at_an_already_visited_dispatch() {
        let mut bytes = vec![
            0x74, 5, // je other_receiver
            0x48, 0x89, 0xce, // mov rsi,rcx
            0xeb, 3, // jmp dispatch
            0x48, 0x89, 0xd6, // other_receiver: mov rsi,rdx
        ];
        bytes.extend_from_slice(&THUNK[8..]); // dispatch: use rsi as the controller
        assert!(RpcImplementations::discover_rpc_implementation(&bytes, 0x1000)
            .unwrap_err()
            .contains("Inconsistent receiver"));
    }

    #[test]
    fn rejects_wrong_receiver_table_and_offset() {
        for (index, byte) in [(2, 0xd6), (10, 0xd1), (13, 0x07), (16, 0x41), (19, 0xff)] {
            let mut bytes = THUNK.to_vec();
            bytes[index] = byte;
            assert!(RpcImplementations::discover_rpc_implementation(&bytes, 0x1000).is_err());
        }
    }

    #[test]
    fn rejects_a_second_context_call_or_a_path_skipping_the_call() {
        let mut twice = THUNK[..20].to_vec();
        twice.extend_from_slice(&THUNK[8..]);
        assert!(RpcImplementations::discover_rpc_implementation(&twice, 0x1000).is_err());
        let mut skipped = THUNK.to_vec();
        skipped.splice(8..8, [0x74, 12]);
        assert!(RpcImplementations::discover_rpc_implementation(&skipped, 0x1000).is_err());
    }
}
