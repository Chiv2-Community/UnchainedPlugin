# Rust file layout

After module documentation, attributes, and imports, place Rust items in this order:

1. `static` declarations.
2. Detour functions, regardless of visibility.
3. Public structs.
4. `impl` blocks that expose public methods or implement public traits.
5. Public free functions.

Treat `pub(crate)` and `pub(super)` items as public for this ordering. Place private
helpers after the public API. If the file has unit tests, make the private
`#[cfg(test)] mod tests` block or `mod tests;` declaration the last item.
