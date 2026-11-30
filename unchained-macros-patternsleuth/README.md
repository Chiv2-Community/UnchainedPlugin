# unchained-macros-patternsleuth

Patternsleuth backend for `unchained-macros-core`.

- `PatternsleuthResolver<S>` resolves a named scan result or provider offset for selector `S`.
- Set `pub type BindingSelector = PlatformType;` in the declaring crate root (`()` for no selection).
  Plain, custom, and offset declarations use it; dictionaries infer `S` from their keys.
- `startup_resolvers(platform)` discovers consumed scan roots for that selector type and value.
- Import `SelectorContextExt` to call `platform.eval(...)` or `platform.resolve_many(...)`.
  Transitive scans read the same selector value from the Patternsleuth context.
- `ScanContext` contains the module base and resolved relative offsets.
- `require_resolver!` registers scan side effects/offset-map providers.
- `define_offset_resolver!(Key)` declares a typed resolver for an RVA supplied
  by an offset-map provider. Bind it with core's ordinary `bind_resolved_func`.

Batch scans before initializing bindings; do not launch a separate scan per method.
Key persisted offsets by build and platform; bump the cache format when selection policy changes. UObject/runtime resolver
addresses are not requirements for this backend's scan cache.

Import binding, detour, patch, and selector APIs directly from core. This crate
exports only backend-specific scanning and offset-provider APIs.
