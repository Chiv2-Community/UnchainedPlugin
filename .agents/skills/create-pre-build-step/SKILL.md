---
name: create-pre-build-step
description: Add an existing Cargo pre-build step to a workspace package, or create or update a shared step under build/.
---

# Add or create a pre-build step

1. Check the [step list](../../../build/README.md). Reuse an existing step if it does the required work.
2. For new behavior, create or update `build/<step_name>.rs` with a `pub fn run()` entry point. For example, `check-assets` maps to `build/check_assets.rs`. Use lowercase kebab-case; `build` is reserved. Cargo runs the step from the consuming package’s directory. Emit `cargo:rerun-if-changed` for input files and `cargo:rerun-if-env-changed` for environment inputs.
3. Edit the consuming package’s `Cargo.toml`. Preserve existing steps and put the new one in execution order. For example, to run `check-assets` after `format`:

   ```toml
   [package.metadata]
   pre-build-steps = ["format", "check-assets"]
   ```

4. Ensure `[package].build` points to the shared `build/build.rs` relative to the manifest (`"../build/build.rs"` for a top-level crate). Add `unchained-build-plan.workspace = true` and any dependencies the selected steps use under `[build-dependencies]`. The build plan discovers step modules by name; no registry edit is needed.
5. Document new steps in `build/README.md`. Build the consuming package for its supported target and verify the step’s effect.
