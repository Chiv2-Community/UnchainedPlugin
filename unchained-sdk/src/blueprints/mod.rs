//! Game-thread initialization for reflected native bindings and dummy entry listeners.

mod dummy_exec;
mod reflection;

use crate::Chivalry2::Engine::FFrame;
use unchained_macros_core::initialize_bindings_for;
use unchained_macros_kismet::{ExecEnvironment, KismetContext, KismetExecResolver, KismetReflectionResolver};

/// # Safety
/// Call on the game thread with callers quiescent after the early native bindings
/// and hooks are installed.
pub unsafe fn context(module_base: usize) -> Result<KismetContext, String> {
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
    Ok(unsafe {
        KismetContext::new(reflection::EngineReflection, environment)
            .with_dummy_dispatch(dummy_exec::dispatch_dummy_exec)
    })
}

/// # Safety
/// Call on the game thread with native callers quiescent.
pub unsafe fn initialize(context: &KismetContext, platform: crate::PlatformType) -> Result<(), String> {
    unsafe {
        initialize_bindings_for::<KismetReflectionResolver<crate::PlatformType>>(context, platform)?;
        unchained_macros_core::attach_hooks_for::<KismetReflectionResolver<crate::PlatformType>>(platform)
            .map_err(|e| e.to_string())?;
        initialize_bindings_for::<KismetExecResolver<crate::PlatformType>>(context, platform)?;
        unchained_macros_core::attach_hooks_for::<KismetExecResolver<crate::PlatformType>>(platform)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// # Safety
/// Apply only at the declared phase, with callers quiescent on the game thread.
pub unsafe fn apply_patches(
    context: &KismetContext,
    platform: crate::PlatformType,
    phase: unchained_macros_core::PatchPhase,
    writer: &mut impl unchained_macros_core::PatchWriter,
    state: &mut unchained_macros_core::PatchState,
) -> Result<(), String> {
    unsafe {
        unchained_macros_core::apply_patches_for::<KismetReflectionResolver<crate::PlatformType>, _>(
            context, platform, phase, writer, state,
        )?;
    }
    Ok(())
}
