use crate::{blueprints, PlatformType};
mod patch_writer;
use patch_writer::NativePatchWriter;
use std::collections::HashMap;
use unchained_macros_core::{
    apply_patches_for, attach_hooks_for, initialize_bindings_for, initialize_value_bindings, PatchState,
};
use unchained_macros_patternsleuth::{PatternsleuthResolver, ScanContext};

type Native = PatternsleuthResolver<PlatformType>;

/// Initialize native registrations and return the remaining game-thread work.
///
/// # Safety
/// The offsets must describe this live module and platform. Call once with
/// native callers quiescent, before the engine can enter the installed hooks.
pub unsafe fn initialize(
    module_base: usize,
    offsets: &HashMap<String, u64>,
    platform: PlatformType,
) -> Result<EngineInitCallback, String> {
    let scan = ScanContext::new(module_base, offsets);
    let mut patches = PatchState::default();
    unsafe {
        initialize_value_bindings::<Native>(module_base, offsets, platform);
        initialize_bindings_for::<Native>(&scan, platform)?;
        apply_patches_for::<Native, _>(&scan, platform, &mut NativePatchWriter, &mut patches)?;
        attach_hooks_for::<Native>(platform).map_err(|e| e.to_string())?;
    }
    Ok(EngineInitCallback {
        module_base,
        platform,
        patches,
    })
}

#[must_use = "run this callback on the game thread at FEngineLoop::Init entry"]
pub struct EngineInitCallback {
    module_base: usize,
    platform: PlatformType,
    patches: PatchState,
}

impl EngineInitCallback {
    /// # Safety
    /// Run on the game thread after PreInit registers native classes, before
    /// FEngineLoop::Init loads the frontend, with reflected callers quiescent.
    pub unsafe fn run(mut self) -> Result<(), String> {
        crate::interop::engine::thread::GameThread::record()?;
        unsafe {
            blueprints::initialize(
                self.module_base,
                self.platform,
                &mut NativePatchWriter,
                &mut self.patches,
            )?;
        }
        Ok(())
    }
}
