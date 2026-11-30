//! Game-thread initialization for reflected native bindings and dummy entry listeners.

mod dummy_exec;
mod reflection;

use crate::Chivalry2::Engine::FFrame;
use unchained_macros_core::{apply_patches_for, initialize_bindings_for, PatchPhase, PatchState, PatchWriter};
use unchained_macros_kismet::{ExecEnvironment, KismetContext, KismetExecResolver, KismetReflectionResolver};

/// # Safety
/// Call on the game thread with callers quiescent after the early native bindings
/// and hooks are installed. Pass `bindings_ready` only after a successful initialization.
pub unsafe fn initialize(
    module_base: usize,
    platform: crate::PlatformType,
    phase: PatchPhase,
    bindings_ready: bool,
    writer: &mut impl PatchWriter,
    patches: &mut PatchState,
) -> Result<(), String> {
    let environment = ExecEnvironment {
        module_base,
        frame_step: FFrame::__UNCHAINED_TARGET_Step
            .binding()
            .entry_address()
            .ok_or("FFrame::Step is unbound")?
            .get(),
        frame_step_explicit: FFrame::__UNCHAINED_TARGET_StepExplicitProperty
            .binding()
            .entry_address()
            .ok_or("FFrame::StepExplicitProperty is unbound")?
            .get(),
        frame_code_offset: std::mem::offset_of!(FFrame, code),
    };
    let context = unsafe {
        KismetContext::new(reflection::EngineReflection, environment)
            .with_dummy_dispatch(dummy_exec::dispatch_dummy_exec)
    };
    unsafe {
        if !bindings_ready {
            initialize_bindings_for::<KismetReflectionResolver<crate::PlatformType>>(&context, platform)?;
        }
        apply_patches_for::<KismetReflectionResolver<crate::PlatformType>, _>(
            &context, platform, phase, writer, patches,
        )?;
        if bindings_ready {
            return Ok(());
        }
        unchained_macros_core::attach_hooks_for::<KismetReflectionResolver<crate::PlatformType>>(platform)
            .map_err(|e| e.to_string())?;
        initialize_bindings_for::<KismetExecResolver<crate::PlatformType>>(&context, platform)?;
        unchained_macros_core::attach_hooks_for::<KismetExecResolver<crate::PlatformType>>(platform)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
