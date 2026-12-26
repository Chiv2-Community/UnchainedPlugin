# Updating `unchained-sdk`

This workspace crate describes the native types and calls the plugin uses.
Update individual Rust declarations here when a game build changes. The build
generates documentation and binding code from those declarations. It cannot
infer the game's layouts or calling conventions.

## Follow one binding from SDK to plugin

Suppose a game update changes `FUDPPing::UDPEcho`. First determine whether the
address search, call signature or plugin behavior changed.

1. Open [`Icmp.rs`](src/Chivalry2/Engine/Runtime/Online/ICMP/Icmp.rs).
   `define_pattern_resolver!` declares `FUDPPing__UDPEcho`. If only the search
   changed, update the existing resolver and [test a fresh scan](#verify-a-resolver-change).
   Preserve its name: the name doubles as the cached key.
2. Check the declaration against the native source and supported builds.
   `#[runtime_bindings]` expands the impl; `#[bind_resolved_func(FUDPPing__UDPEcho)]`
   connects the empty `pub unsafe fn` to its resolver. This is a static method.
   The opaque callback pointer models a native by-value argument. Preserve
   `#[native_by_value]` and the callback lifetime when editing this declaration.
3. Follow the import into the [plugin's IPv6 handler](../unchained-plugin/src/unchained/runtime_modifications/networking/ipv6_support.rs).
   `#[bind_func_detour]` checks its signature against the SDK declaration.
   Update all callers and the callback together. Calling the binding inside the
   replacement reaches the original. Keep endpoint normalization in the plugin.
4. For a new file, export it from its parent `mod.rs` and check the whole
   public import path. Methods used across crates need `pub`; generated callback
   metadata follows the method visibility. Check feature gates on both sides.
   For example, `loose_assets` in the [plugin manifest](../unchained-plugin/Cargo.toml)
   enables `unchained-sdk/loose_assets` in the [SDK manifest](Cargo.toml).

Mirror UE 4.25-plus header paths under `src/Chivalry2`, preserving native names.
For TBL code, use the original location when known and mark inferred locations.
For methods reimplemented because UE inlines them,
explain that reason in rustdoc and use `#[inline]` (`#[inline(always)]` for
`FORCEINLINE`). See [source layout and source links](../docs/engine-sources.md)
and [binding safety](../docs/native-bindings.md).

## Choose the declaration

| Evidence | Use |
| --- | --- |
| Unique native function entry or a computed search | [Patternsleuth resolvers](../unchained-macros-patternsleuth/resolvers.md) and `bind_resolved_func`. Check each storefront. |
| Several offsets from one search | [OpenAPIClientApi.rs](src/Chivalry2/Plugins/OnlineSubsystemPlayFab/OpenAPIMerged/OpenAPIClientApi.rs) uses `require_resolver!(CreateHttpRequest)` so the producer runs. Its `OffsetProvider` supplies module-relative offsets under the exact keys declared by `define_offset_resolver!`. |
| Native global or pointer slot | [`bind_resolved_value`](../unchained-macros-core/README.md#native-globals). Distinguish the address of storage from the pointer it contains. |
| Virtual call through a known table | [`rust_ctables::cpp_struct`](../CONTRIBUTING.md#declare-vtable-methods). Verify the byte offset and receiver. |
| Reflected method, dummy exec wrapper or RPC | [Kismet bindings](../docs/kismet-runtime-bindings.md). A dummy method accepts only an entry listener. |

At startup, linked registrations determine which addresses the plugin needs
for the selected storefront. The [SDK bootstrap](src/bootstrap.rs) initializes
values and functions, applies patches and attaches hooks. Reflection runs
later on the game thread at `FEngineLoop::Init`. Calling a binding before its
phase completes can panic.

## Change a macro

If the declaration already expresses the native contract, change the SDK or
its caller. Change a macro when several declarations need a new supported form
or its expansion is wrong.

1. Start with a minimal consumer in the relevant `tests/` directory. Include
   the valid case and the failure you expect for an invalid declaration.
2. Follow the public macro to its definition. For example,
   [`bind_resolved_func`](../unchained-macros-core/impl/src/lib.rs) delegates
   to [function expansion](../unchained-macros-core/impl/src/function.rs).
   Keep the generated code compatible with the public runtime crate and
   update its examples. Edit the macro source, never the build output.
3. Check the appropriate pair: [core](../unchained-macros-core/README.md) for
   signatures, registrations and callbacks, [Patternsleuth](../unchained-macros-patternsleuth/README.md)
   for scan declarations, [Kismet](../unchained-macros-kismet/README.md) for
   reflected calls. Procedural macro implementations live in each `impl/`;
   declarative macros and runtime support live under `src/`.
4. If generated rustdoc changes, check the
   [pre-build steps](../build/README.md) and run
   `cargo test --locked -p unchained-macros-native-docs-generator`.

## Check your change

Run from the workspace root. `cargo test` alone selects the plugin. On Windows
with the repository toolchain, select the SDK, plugin and affected macro pairs
explicitly. Keep integration tests enabled:

```powershell
cargo fmt-macros --check
cargo test --locked -p unchained-sdk -p UnchainedPlugin
cargo test --locked -p unchained-macros-core -p unchained-macros-core-impl
cargo test --locked -p unchained-macros-patternsleuth -p unchained-macros-patternsleuth-impl
cargo test --locked -p unchained-macros-kismet -p unchained-macros-kismet-impl
```

For a patch, start with `cargo test --locked -p unchained-macros-patternsleuth --test selected_patches`.
Test changed features enabled and disabled. [CI](../.github/workflows/ci.yml)
also runs Windows debug and release tests with warnings denied and checks a
build without `server_registration`. [Cross-building](../README.md#building-the-windows-dll-on-linux)
checks compilation; live ABI and gameplay checks still require the game.

## Verify a resolver change

The [cache](../unchained-plugin/src/unchained/resolver_cache/build_info.rs)
can reuse an address when the plugin version, game executable hash, storefront,
format and key are unchanged. Editing a pattern under the same key can leave
that entry usable. A different Saved suffix does not isolate the cache.

1. Stop the game. Back up and move aside only the matching
   `%LOCALAPPDATA%\Chivalry 2\Saved\Config\<platform>-<crc>-v3.build.json`.
   Confirm the [filename format](../unchained-plugin/src/unchained/resolver_cache/storage.rs)
   for your checkout. Use an isolated test account if the file is unclear.
2. Launch with the rebuilt DLL. Check the [log](../docs/logging.md#log-location)
   for a scan and `Build info saved. Please restart the application.` If the
   game exits after that message, start it again. A `-67` exit can also indicate
   scan or initialization failure; inspect the error before retrying.
3. Confirm `Applied patches and hooks in preinit`, exercise the affected path
   and repeat with a warm cache. Record the build, storefront and outcomes in
   your [pull request](../CONTRIBUTING.md#your-first-change).
