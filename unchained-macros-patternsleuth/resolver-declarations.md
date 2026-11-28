Declare a named resolver from a pattern list or selector dictionary.
Qualified dictionary keys identify the enum and its `Selector` type.

```
#[unchained_macros_core::resolver_selection_key(require = [First, Second], fallback = Other)]
pub enum Key { First, Second, Other }
unchained_macros_patternsleuth::define_pattern_resolver!(Example, {
    Key::First: ["AA BB"], Key::Second: None, Key::Other: ["CC DD"],
});
fn main() {
    use unchained_macros_core::ResolverDeclaration;
    assert!(Example::DESCRIPTOR.supports(Key::First));
    assert!(!Example::DESCRIPTOR.supports(Key::Second));
}
```

The first declared entry on the fallback chain wins. `None` disables
resolution and stops fallback. A nonempty pattern list is scanned as-is: missing
binary matches or ambiguity do not cause fallback. Empty lists are forbidden.
Required keys must be explicit even when the enum declares a fallback.
See the [resolver reference](resolvers.md) for inline bodies and custom searches.

Missing required keys fail compilation:

```compile_fail
# fn main() {}
#[unchained_macros_core::resolver_selection_key(require = [First, Second])]
pub enum Key { First, Second }
unchained_macros_patternsleuth::define_pattern_resolver!(Invalid, { Key::First: ["AA BB"] });
```

Empty entries fail compilation:

```compile_fail
# fn main() {}
#[unchained_macros_core::resolver_selection_key]
pub enum Key { First }
unchained_macros_patternsleuth::define_pattern_resolver!(Invalid, { Key::First: [] });
```

Duplicate entries fail compilation, including `None`:

```compile_fail
# fn main() {}
#[unchained_macros_core::resolver_selection_key]
pub enum Key { First }
unchained_macros_patternsleuth::define_pattern_resolver!(Invalid, {
    Key::First: None, Key::First: ["AA BB"],
});
```

Unknown variants and mixed enum types fail compilation:

```compile_fail
# fn main() {}
#[unchained_macros_core::resolver_selection_key]
pub enum Key { First }
unchained_macros_patternsleuth::define_pattern_resolver!(Invalid, { Key::Missing: ["AA BB"] });
```

```compile_fail
# fn main() {}
#[unchained_macros_core::resolver_selection_key]
pub enum Key { First }
#[unchained_macros_core::resolver_selection_key]
enum Other { First }
unchained_macros_patternsleuth::define_pattern_resolver!(Invalid, {
    Key::First: ["AA BB"], Other::First: ["CC DD"],
});
```
