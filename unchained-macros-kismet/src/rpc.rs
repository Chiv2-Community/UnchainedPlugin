//! Checked ProcessEvent transport for generated native RPC declarations.
use crate::{
    schema::{self, Parameter},
    KismetContext,
};
use std::{ffi::c_void, sync::OnceLock};

pub type RpcDispatch = unsafe fn(*mut c_void, usize, *mut c_void);

#[derive(Clone, Copy)]
pub(crate) struct ReadyRpc {
    dispatch: RpcDispatch,
    function: usize,
    thread: u32,
}

pub struct RpcBinding {
    arguments: &'static [(Parameter, usize)],
    size: usize,
    with_validation: bool,
    ready: OnceLock<ReadyRpc>,
}

impl RpcBinding {
    pub const fn new(arguments: &'static [(Parameter, usize)], size: usize) -> Self {
        Self {
            arguments,
            size,
            with_validation: false,
            ready: OnceLock::new(),
        }
    }

    pub const fn with_validation(mut self, enabled: bool) -> Self {
        self.with_validation = enabled;
        self
    }

    pub(crate) unsafe fn prepare(
        &self,
        context: &KismetContext,
        owner: &str,
        member: &str,
    ) -> Result<ReadyRpc, String> {
        let (info, schema) = unsafe { context.reflection.find_exec_schema(owner, member)? };
        if info.arguments()? as usize != self.arguments.len()
            || info.return_value_offset != u16::MAX
            || schema.function_identity == 0
            || schema.parameters.len() != self.arguments.len()
        {
            return Err(format!(
                "{owner}::{member}: expected a void RPC with matching arguments"
            ));
        }
        let (size, dispatch) = unsafe {
            context
                .reflection
                .rpc_transport(schema.function_identity, self.with_validation)?
        };
        if size > self.size {
            return Err(format!("{owner}::{member}: RPC frame too small"));
        }
        for (property, (expected, offset)) in schema.parameters.iter().zip(self.arguments) {
            if property.flags & schema::PARM == 0
                || property.flags & schema::RETURN_PARM != 0
                || property.array_dim != 1
                || (property.flags & (schema::REFERENCE_PARM | schema::OUT_PARM) != 0
                    && property.flags & schema::CONST_PARM == 0)
                || !schema::matches(&property.kind, expected.kind)
                || property.size != expected.size
                || property.offset != *offset
                || offset.checked_add(expected.size).is_none_or(|end| end > size)
            {
                return Err(format!(
                    "{owner}::{member}: incompatible RPC parameter at offset {offset}"
                ));
            }
        }
        Ok(ReadyRpc {
            dispatch,
            function: schema.function_identity,
            thread: context.observation_thread,
        })
    }

    pub(crate) fn publish(&self, ready: ReadyRpc) {
        self.ready.get_or_init(|| ready);
    }

    /// # Safety
    /// `object` must be a live instance of the declared class. `params` must be its generated frame.
    pub unsafe fn send(&self, object: *mut c_void, params: *mut c_void) -> Result<(), String> {
        let ready = self.ready.get().ok_or("RPC binding is not initialized")?;
        if object.is_null() || ready.thread != crate::exec_binding::current_thread_id() {
            return Err("RPC requires a live receiver on the game thread".into());
        }
        unsafe { (ready.dispatch)(object, ready.function, params) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        schema::{FunctionSchema, PropertyKind, PropertyMetadata},
        ExecEnvironment, FunctionMetadata, Reflection,
    };

    struct Host {
        offset: usize,
        network: bool,
    }
    unsafe impl Reflection for Host {
        unsafe fn find_function(&self, _: &str, _: &str) -> Result<FunctionMetadata, String> {
            Ok(FunctionMetadata {
                is_native: true,
                exec_thunk: 7,
                num_parms: 1,
                return_value_offset: u16::MAX,
            })
        }
        unsafe fn find_exec_schema(
            &self,
            owner: &str,
            member: &str,
        ) -> Result<(FunctionMetadata, FunctionSchema), String> {
            Ok((
                unsafe { self.find_function(owner, member)? },
                FunctionSchema {
                    function_identity: 11,
                    parameters: vec![PropertyMetadata {
                        identity: 13,
                        kind: PropertyKind::Int,
                        size: 4,
                        array_dim: 1,
                        flags: schema::PARM,
                        offset: self.offset,
                    }],
                },
            ))
        }
        unsafe fn rpc_transport(&self, _: usize, _: bool) -> Result<(usize, RpcDispatch), String> {
            if !self.network {
                return Err("Not a network RPC".into());
            }
            Ok((4, record))
        }
    }
    unsafe fn record(object: *mut c_void, function: usize, params: *mut c_void) {
        assert_eq!(function, 11);
        unsafe { object.cast::<i32>().write(params.cast::<i32>().read()) };
    }
    #[test]
    fn dispatch_requires_a_published_network_function_and_matching_frame() {
        let binding = RpcBinding::new(
            &[(
                Parameter {
                    kind: "IntProperty",
                    size: 4,
                },
                0,
            )],
            4,
        );
        let mut received = 0i32;
        let mut argument = 42i32;
        let object = (&raw mut received).cast();
        let frame = (&raw mut argument).cast();
        assert!(unsafe { binding.send(object, frame) }.is_err());
        for (offset, network) in [(0, false), (1, true), (0, true)] {
            let context = unsafe {
                KismetContext::new(
                    Host { offset, network },
                    ExecEnvironment {
                        module_base: 1,
                        frame_step: 2,
                        frame_step_explicit: 3,
                        frame_code_offset: 4,
                    },
                )
            };
            let ready = unsafe { binding.prepare(&context, "Controller", "Message") };
            if offset != 0 || !network {
                assert!(ready.is_err());
            } else {
                binding.publish(ready.unwrap());
            }
        }
        unsafe { binding.send(object, frame) }.unwrap();
        assert_eq!(received, 42);
    }
}
