//! Game-thread initialization for reflected native bindings and dummy entry listeners.

mod dummy_exec;
mod reflection;

use crate::Chivalry2::Engine::FFrame;
use unchained_macros_core::{apply_patches_for, initialize_bindings_for, PatchPhase, PatchState, PatchWriter};
use unchained_macros_kismet::{ExecEnvironment, KismetContext, KismetExecResolver, KismetReflectionResolver};

/// Reuse across both calls for one engine initialization.
#[derive(Default)]
pub struct BlueprintInitialization {
    bindings_ready: bool,
    patches: PatchState,
}

impl BlueprintInitialization {
    /// # Safety
    /// Call on the game thread before FEngineLoop::Init, after early bindings are ready.
    pub unsafe fn pre_engine_initialize(
        &mut self,
        module_base: usize,
        platform: crate::PlatformType,
        writer: &mut impl PatchWriter,
    ) -> Result<(), String> {
        unsafe { self.initialize(module_base, platform, PatchPhase::PreEngineInit, writer) }
    }

    /// # Safety
    /// Call on the game thread after FEngineLoop::Init returns, with callers quiescent.
    pub unsafe fn post_engine_initialize(
        &mut self,
        module_base: usize,
        platform: crate::PlatformType,
        writer: &mut impl PatchWriter,
    ) -> Result<(), String> {
        unsafe { self.initialize(module_base, platform, PatchPhase::PostEngineInit, writer) }
    }

    unsafe fn initialize(
        &mut self,
        module_base: usize,
        platform: crate::PlatformType,
        phase: PatchPhase,
        writer: &mut impl PatchWriter,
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
            if !self.bindings_ready {
                initialize_bindings_for::<KismetReflectionResolver<crate::PlatformType>>(&context, platform)?;
            }
            apply_patches_for::<KismetReflectionResolver<crate::PlatformType>, _>(
                &context,
                platform,
                phase,
                writer,
                &mut self.patches,
            )?;
            if self.bindings_ready {
                return Ok(());
            }
            unchained_macros_core::attach_hooks_for::<KismetReflectionResolver<crate::PlatformType>>(platform)
                .map_err(|e| e.to_string())?;
            initialize_bindings_for::<KismetExecResolver<crate::PlatformType>>(&context, platform)?;
            unchained_macros_core::attach_hooks_for::<KismetExecResolver<crate::PlatformType>>(platform)
                .map_err(|e| e.to_string())?;
        }
        self.bindings_ready = true;
        Ok(())
    }
}
