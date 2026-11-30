use crate::{blueprints, PlatformType};
use std::collections::HashMap;
use unchained_macros_core::{
    apply_patches_for, attach_hooks_for, initialize_bindings_for, initialize_value_bindings, PatchPhase, PatchState,
    WindowsPatchWriter,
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
) -> Result<PostEngineInitCallback, String> {
    let scan = ScanContext::new(module_base, offsets);
    let mut patches = PatchState::default();
    unsafe {
        initialize_value_bindings::<Native>(module_base, offsets, platform);
        initialize_bindings_for::<Native>(&scan, platform)?;
        apply_native_patches(&scan, platform, PatchPhase::PreEngineInit, &mut patches)?;
        attach_hooks_for::<Native>(platform).map_err(|e| e.to_string())?;
    }
    Ok(PostEngineInitCallback {
        scan,
        platform,
        patches,
    })
}

#[must_use = "run this callback on the game thread after engine initialization"]
pub struct PostEngineInitCallback {
    scan: ScanContext,
    platform: PlatformType,
    patches: PatchState,
}

impl PostEngineInitCallback {
    /// # Safety
    /// Run on the game thread after engine initialization, with callers quiescent.
    pub unsafe fn run(mut self) -> Result<(), String> {
        unsafe {
            blueprints::initialize(
                self.scan.base,
                self.platform,
                &mut WindowsPatchWriter,
                &mut self.patches,
            )?;
            apply_native_patches(&self.scan, self.platform, PatchPhase::PostEngineInit, &mut self.patches)
        }
    }
}

unsafe fn apply_native_patches(
    scan: &ScanContext,
    platform: PlatformType,
    phase: PatchPhase,
    patches: &mut PatchState,
) -> Result<(), String> {
    for result in unsafe { apply_patches_for::<Native, _>(scan, platform, phase, &mut WindowsPatchWriter, patches)? } {
        if result.applied {
            unchained_log4rs::sinfo!("Patch applied: {} ({})", result.name, result.resolver);
        } else {
            unchained_log4rs::sdebug!("Patch skipped: {} ({})", result.name, result.resolver);
        }
    }
    Ok(())
}
