//! A UInterface exec receives the native interface subobject as its entry receiver.
use crate::{ExecEnvironment, LiveThunkAddress};
use binary_bloodhound::{ValueOrigin, VtableCallTracker};
use iced_x86::{Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Register};

impl ExecEnvironment {
    pub(super) unsafe fn interface_slot(self, thunk: LiveThunkAddress, arguments: u8) -> Result<usize, String> {
        let range = unsafe { self.extent(thunk.0)? };
        let bytes = unsafe { std::slice::from_raw_parts(range.start as *const u8, range.len()) };
        find_slot(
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

#[derive(Clone, Copy, PartialEq, Eq)]
struct Dispatch {
    index: usize,
    slot: usize,
}

// Step and StepExplicitProperty form diamonds. Follow both arms independently:
// taking only the first path to a join could hide a different receiver.
fn find_slot(bytes: &[u8], start: u64, steps: [u64; 2], arguments: u8) -> Result<usize, String> {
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
    let mut paths = vec![Path {
        remaining: arguments,
        ..Path::default()
    }];
    let mut dispatch = None;
    let mut budget = 4096usize;
    while let Some(mut path) = paths.pop() {
        loop {
            budget = budget.checked_sub(1).ok_or("Excessive interface control flow")?;
            let index = path.index;
            let op = code.get(index).ok_or("Missing interface dispatch")?;
            let call = path.tracker.observe(op, &mut info);
            match op.flow_control() {
                FlowControl::Next => {}
                FlowControl::Call if op.is_call_near() && steps.contains(&op.near_branch_target()) => {
                    path.remaining = path.remaining.checked_sub(1).ok_or("Extra interface argument step")?;
                }
                FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                    let target = code
                        .binary_search_by_key(&op.near_branch_target(), |i| i.ip())
                        .map_err(|_| "Branch outside interface instructions")?;
                    if target <= index {
                        return Err("Loop before interface dispatch".into());
                    }
                    if op.flow_control() == FlowControl::UnconditionalBranch {
                        path.index = target;
                        continue;
                    }
                    paths.push(Path {
                        index: target,
                        ..path.clone()
                    });
                }
                FlowControl::IndirectCall if path.remaining == 0 => {
                    let call = call
                        .filter(|call| {
                            call.vptr_byte_offset == 0
                                && call.object_instance_origin == ValueOrigin::EntryRegister(Register::RCX)
                        })
                        .ok_or("Interface call lost the entry receiver")?;
                    let site = Dispatch {
                        index,
                        slot: call.slot_byte_offset,
                    };
                    if dispatch.replace(site).is_some_and(|prior| prior != site) {
                        return Err("Ambiguous interface dispatch".into());
                    }
                    break;
                }
                _ => return Err("Unsupported instruction before interface dispatch".into()),
            }
            path.index += 1;
        }
    }
    let Dispatch { index, slot } = dispatch.ok_or("Missing interface dispatch")?;
    verify_cleanup(&code[index + 1..])?;
    Ok(slot)
}

// Array destructors loop and may call other vtables, but cannot re-enter the dispatch.
fn verify_cleanup(cleanup: &[Instruction]) -> Result<(), String> {
    for op in cleanup {
        match op.flow_control() {
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch => {
                if cleanup
                    .binary_search_by_key(&op.near_branch_target(), |i| i.ip())
                    .is_err()
                {
                    return Err("Interface cleanup branches outside cleanup".into());
                }
            }
            FlowControl::Next | FlowControl::Call | FlowControl::IndirectCall | FlowControl::Return => {}
            _ => return Err("Unsupported interface cleanup".into()),
        }
    }
    if !cleanup
        .last()
        .is_some_and(|op| op.flow_control() == FlowControl::Return)
    {
        return Err("Missing interface wrapper return".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrapper() -> Vec<u8> {
        vec![
            0x48, 0x89, 0xcb, // mov rbx,rcx
            0x74, 7, // choose a step
            0xe8, 0xf6, 0, 0, 0, // call 0x1100
            0xeb, 5, 0xe8, 0xef, 1, 0, 0, // call 0x1200
            0x48, 0x89, 0xd9, // mov rcx,rbx
            0x48, 0x8b, 0x01, // mov rax,[rcx]
            0xff, 0x50, 0x38, // call [rax+56]
            0x90, 0x75, 0xfd, // cleanup loop
            0xc3,
        ]
    }

    fn slot(code: &[u8]) -> Result<usize, String> {
        find_slot(code, 0x1000, [0x1100, 0x1200], 1)
    }

    #[test]
    fn step_paths_must_agree_before_looping_cleanup() {
        let mut code = wrapper();
        assert_eq!(slot(&code), Ok(56));
        code[28] = 0xfa; // back to the call
        assert!(slot(&code).is_err());
    }

    #[test]
    fn rejects_a_wrong_receiver_on_just_one_path() {
        let mut code = wrapper();
        code[11] += 3;
        code.splice(17..17, [0x48, 0x89, 0xf3]); // mov rbx,rsi on explicit path
        assert!(slot(&code).unwrap_err().contains("receiver"));
    }

    #[test]
    fn rejects_skipped_argument_and_divergent_calls() {
        let mut code = wrapper();
        code[4] = 12; // skip both steps
        assert!(slot(&code).is_err());
        let mut code = wrapper();
        code.splice(10..12, code[17..26].to_vec());
        code[4] += 7;
        code[20] -= 7;
        assert!(slot(&code).unwrap_err().contains("Ambiguous"));
    }
}
