use unchained_macros_kismet::{
    schema::FunctionSchema, ExecEnvironment, FunctionMetadata, KismetContext, LiveThunkAddress, NetworkRole, Reflection,
};

// These tests bind VM wrappers directly; no native body is decoded.
const OBSERVATION_ENVIRONMENT: ExecEnvironment = ExecEnvironment {
    module_base: 1,
    frame_step: 2,
    frame_step_explicit: 3,
    frame_code_offset: 0,
};

type ReflectedExec = Result<(FunctionMetadata, FunctionSchema), String>;

struct ExecReflection<F>(F);

unsafe impl<F: Fn(&str, &str) -> ReflectedExec> Reflection for ExecReflection<F> {
    unsafe fn find_function(&self, owner: &str, member: &str) -> Result<FunctionMetadata, String> {
        (self.0)(owner, member).map(|(function, _)| function)
    }

    unsafe fn find_exec_schema(&self, owner: &str, member: &str) -> ReflectedExec {
        (self.0)(owner, member)
    }
}

// The supplied metadata and schema must describe the wrapper invoked by the test.
pub unsafe fn observation_context(lookup: impl Fn(&str, &str) -> ReflectedExec + 'static) -> KismetContext {
    unsafe { KismetContext::new(ExecReflection(lookup), OBSERVATION_ENVIRONMENT) }
}

pub fn static_function(exec_thunk: LiveThunkAddress, num_parms: u8, return_value_offset: u16) -> FunctionMetadata {
    FunctionMetadata {
        is_native: true,
        is_static: true,
        network: NetworkRole::Local,
        exec_thunk,
        num_parms,
        return_value_offset,
    }
}
