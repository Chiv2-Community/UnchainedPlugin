use unchained_macros_kismet::{ExecEnvironment, FunctionMetadata, LiveThunkAddress, NetworkRole};

// These tests bind VM wrappers directly; no native body is decoded.
pub const OBSERVATION_ENVIRONMENT: ExecEnvironment = ExecEnvironment {
    module_base: 1,
    frame_step: 2,
    frame_step_explicit: 3,
    frame_code_offset: 0,
};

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
