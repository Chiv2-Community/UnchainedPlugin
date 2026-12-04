# Unreal Engine bindings

- Use the original UE method name when the Rust implementation is functionally identical.
- When reimplementing a method because UE inlines it, mark it `#[inline]` (`#[inline(always)]` for UE `FORCEINLINE`).
- In the method’s rustdoc, name the UE method and its source header, and state that UE inlining is the reason for the reimplementation.
