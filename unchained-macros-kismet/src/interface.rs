//! A UInterface exec receives the native interface subobject as its entry receiver.
use crate::{rpc::is_entry_receiver, ExecEnvironment, LiveThunkAddress};
use binary_bloodhound::{FunctionEntry, VtableCall, VtableCallTracker};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory};
use patternsleuth::{resolvers::AsyncContext, MemoryTrait};

impl ExecEnvironment {
    pub(super) fn interface_call(
        self,
        ctx: &AsyncContext<'_>,
        root: &FunctionEntry,
        thunk: LiveThunkAddress,
        arguments: u8,
    ) -> Result<VtableCall, String> {
        let bytes = ctx
            .image()
            .memory
            .range(root.start..root.end)
            .map_err(|e| e.to_string())?;
        // Decode relative calls at the live IP so their targets match the host's frame steps.
        find_call(
            bytes,
            thunk.0 as u64,
            [self.frame_step as u64, self.frame_step_explicit as u64],
            arguments,
        )
    }
}

#[derive(Clone, Default)]
struct Path {
    index: usize,
    tracker: VtableCallTracker,
    remaining: u8,
}

fn branch_index(code: &[Instruction], op: &Instruction) -> Result<usize, String> {
    code.binary_search_by_key(&op.near_branch_target(), Instruction::ip)
        .map_err(|_| "Branch outside interface instruction range".into())
}

// Step and StepExplicitProperty form diamonds. Follow both arms independently:
// taking only the first path to a join could hide a different receiver.
fn find_call(bytes: &[u8], start: u64, steps: [u64; 2], arguments: u8) -> Result<VtableCall, String> {
    if arguments == 0 || steps.contains(&0) {
        return Err("Expected a stepped interface wrapper".into());
    }
    if bytes.len() > 4096 {
        return Err("Excessive interface wrapper size".into());
    }
    let code: Vec<_> = Decoder::with_ip(64, bytes, start, DecoderOptions::NONE)
        .into_iter()
        .collect();
    let mut info = InstructionInfoFactory::new();
    let mut path = Path {
        remaining: arguments,
        ..Path::default()
    };
    let mut pending = Vec::new();
    let mut dispatch = None;
    for _ in 0..4096 {
        let op = code.get(path.index).ok_or("Missing interface dispatch")?;
        let call = path.tracker.observe(op, &mut info);
        path.index += 1;
        match op.flow_control() {
            FlowControl::Next => {}
            FlowControl::Call if op.is_call_near() && steps.contains(&op.near_branch_target()) => {
                path.remaining = path.remaining.checked_sub(1).ok_or("Extra interface argument step")?;
            }
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                let target = branch_index(&code, op)?;
                if target < path.index {
                    return Err("Loop before interface dispatch".into());
                }
                if op.flow_control() == FlowControl::ConditionalBranch {
                    pending.push(Path {
                        index: target,
                        ..path.clone()
                    });
                } else {
                    path.index = target;
                }
            }
            FlowControl::IndirectCall if path.remaining == 0 => {
                let call = call
                    .filter(is_entry_receiver)
                    .ok_or("Interface call lost the entry receiver")?;
                if dispatch.is_some_and(|prior| prior != call) {
                    return Err("Ambiguous interface dispatch".into());
                }
                let Some(next) = pending.pop() else {
                    verify_cleanup(&code[path.index..])?;
                    return Ok(call);
                };
                dispatch = Some(call);
                path = next;
            }
            _ => return Err("Unsupported instruction before interface dispatch".into()),
        }
    }
    Err("Excessive interface control flow".into())
}

// Array destructors loop and may call other vtables, but cannot re-enter the dispatch.
fn verify_cleanup(cleanup: &[Instruction]) -> Result<(), String> {
    for op in cleanup {
        match op.flow_control() {
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                branch_index(cleanup, op)?;
            }
            FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall | FlowControl::Return => {}
            _ => return Err("Unsupported interface cleanup".into()),
        }
    }
    if cleanup.last().map(Instruction::flow_control) != Some(FlowControl::Return) {
        return Err("Missing interface wrapper return".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPLICIT_STEP: &[u8] = &[0xe8, 0xef, 1, 0, 0]; // call 0x1200
    const DISPATCH: &[u8] = &[
        0x48, 0x89, 0xd9, // mov rcx,rbx
        0x48, 0x8b, 0x01, // mov rax,[rcx]
        0xff, 0x50, 0x38, // call [rax+56]
    ];

    fn slot(explicit_path: &[u8], cleanup_jump: u8) -> Result<usize, String> {
        let mut code = vec![
            0x48,
            0x89,
            0xcb, // mov rbx,rcx
            0x74,
            7, // choose a step
            0xe8,
            0xf6,
            0,
            0,
            0, // call 0x1100
            0xeb,
            explicit_path.len() as u8, // jump to shared dispatch
        ];
        code.extend_from_slice(explicit_path);
        code.extend_from_slice(DISPATCH);
        code.extend([0x90, 0x75, cleanup_jump, 0xc3]);
        find_call(&code, 0x1000, [0x1100, 0x1200], 1).map(|call| call.slot_byte_offset)
    }

    #[test]
    fn step_paths_must_agree_before_looping_cleanup() {
        assert_eq!(slot(EXPLICIT_STEP, 0xfd), Ok(56));
        assert!(slot(EXPLICIT_STEP, 0xfa).is_err()); // back to the call
    }

    #[test_case::test_case(&[], "Unsupported"; "skipped argument")]
    #[test_case::test_case(&[EXPLICIT_STEP, &[0x48, 0x89, 0xf3]], "receiver"; "receiver replaced by rsi")]
    #[test_case::test_case(&[EXPLICIT_STEP, DISPATCH], "Ambiguous"; "different callsite")]
    fn rejects_invalid_explicit_path(parts: &[&[u8]], diagnostic: &str) {
        assert!(slot(&parts.concat(), 0xfd).unwrap_err().contains(diagnostic));
    }
}
