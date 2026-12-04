# Unreal Engine bindings

- Mirror the original UE 4.25-plus source layout throughout the `Chivalry2` module. For Torn Banner (TBL) code, mirror the original source location where known and use the best-supported presumed location otherwise. Mark inferred locations as such.
- Use the original UE method name when the Rust implementation is functionally identical.
- When reimplementing a method because UE inlines it, mark it `#[inline]` (`#[inline(always)]` for UE `FORCEINLINE`).
- In the method’s rustdoc, state that UE inlining is the reason for the reimplementation.
