//! Consumer-defined selector values and resolver restrictions.

/// A selector chooses resolver behavior for one startup or scan.
/// `#[resolver_selection_key]` implements this for a fieldless enum.
pub trait Selector: Copy + Eq + Send + Sync + 'static {
    const REQUIRED: &'static [Self] = &[];
    fn name(self) -> &'static str;
    fn fallback(self) -> Option<Self> {
        None
    }
}

impl Selector for () {
    fn name(self) -> &'static str {
        "()"
    }
}

/// Select the first explicit dictionary entry. An explicit `None` is terminal.
#[doc(hidden)]
pub fn selected_key<S: Selector>(mut key: S, entries: &[(S, bool)]) -> Option<S> {
    let mut seen = Vec::new();
    loop {
        if let Some((_, enabled)) = entries.iter().find(|(k, _)| *k == key) {
            return enabled.then_some(key);
        }
        if seen.contains(&key) {
            return None;
        }
        seen.push(key);
        key = key.fallback()?;
    }
}

/// Compile-time resolver identity and applicability.
pub trait ResolverDeclaration {
    type Backend: crate::AddressResolver;

    const NAME: &'static str;

    const UNRESTRICTED: bool;

    const DESCRIPTOR: &'static crate::Resolver<Self::Backend>;
}

/// Typed applicability metadata. Empty policies mean unrestricted coverage.
pub trait ResolverSelection<E: Selector>: ResolverDeclaration {
    const SELECTIONS: &'static [(E, bool)];
}

#[doc(hidden)]
pub const fn resolver_selections<R: ResolverSelection<E>, E: Selector>(_: E) -> &'static [(E, bool)] {
    R::SELECTIONS
}
