//! Game-thread initialization for reflected native bindings and dummy entry listeners.

mod exec_listeners;
mod reflection;

use crate::Chivalry2::Engine::FFrame;
use unchained_macros_core::{apply_patches_for, initialize_bindings_for, PatchState, PatchWriter, SelectorSnapshot};
use unchained_macros_kismet::{ExecEnvironment, KismetContext, KismetReflectionResolver};

/// # Safety
/// Call on the game thread with callers quiescent after the early native bindings
/// and hooks are installed. Reuse `patches` when retrying after classes load.
pub unsafe fn initialize(
    module_base: usize,
    snapshot: &SelectorSnapshot,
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
    let context = unsafe { KismetContext::new(reflection::EngineReflection, environment) };
    unsafe {
        initialize_bindings_for::<KismetReflectionResolver>(&context, snapshot)?;
        apply_patches_for::<KismetReflectionResolver, _>(&context, snapshot, writer, patches)?;
        unchained_macros_core::attach_hooks_for::<KismetReflectionResolver>(snapshot).map_err(|e| e.to_string())?;
    }
    if snapshot.get::<crate::PlatformType>()? == crate::PlatformType::STEAM {
        use unchained_macros_kismet::KismetExecResolver;
        unsafe {
            initialize_bindings_for::<KismetExecResolver>(&context, snapshot)?;
            unchained_macros_core::attach_hooks_for::<KismetExecResolver>(snapshot).map_err(|e| e.to_string())?;
        }
    } else {
        unchained_log4rs::swarn!("Blueprint dummy listeners are disabled: exec wrappers are verified only for Steam");
    }
    Ok(())
}
