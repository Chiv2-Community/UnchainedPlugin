use patternsleuth::resolvers::{futures::future::BoxFuture, AsyncContext};

/// A scan root extracts its absolute address from its concrete resolver result.
pub struct ScanRoot {
    pub name: &'static str,
    pub resolve: for<'ctx> fn(&'ctx AsyncContext<'_>) -> BoxFuture<'ctx, patternsleuth::resolvers::Result<u64>>,
}

use std::{collections::HashMap, num::NonZeroUsize};

use unchained_macros_core::*;

pub struct ScanContext {
    pub base: usize,
    pub offsets: HashMap<String, u64>,
}

impl ScanContext {
    pub fn new(base: usize, offsets: &HashMap<String, u64>) -> Self {
        Self {
            base,
            offsets: offsets.clone(),
        }
    }
}

pub struct PatternsleuthResolver<S = ()> {
    marker: std::marker::PhantomData<S>,
    pub key: &'static str,
    pub named: Option<ScanRoot>,
}

impl<S> PatternsleuthResolver<S> {
    pub const fn named(named: ScanRoot) -> Self {
        Self {
            marker: std::marker::PhantomData,
            key: named.name,
            named: Some(named),
        }
    }

    pub const fn offset(key: &'static str) -> Self {
        Self {
            key,
            named: None,
            marker: std::marker::PhantomData,
        }
    }
}

impl<S: Selector> AddressResolver for PatternsleuthResolver<S> {
    type Selector = S;
    type Context = ScanContext;

    unsafe fn resolve(&self, context: &ScanContext) -> Result<NonZeroUsize, String> {
        context
            .offsets
            .get(self.key)
            .and_then(|offset| usize::try_from(*offset).ok())
            .and_then(|offset| context.base.checked_add(offset))
            .filter(|_| context.base != 0)
            .and_then(NonZeroUsize::new)
            .ok_or_else(|| format!("No valid address for resolver {}", self.key))
    }
}

pub struct RequiredResolver {
    pub resolver: &'static dyn unchained_macros_core::__private::ResolverInfo,
}

pub struct OffsetProvider {
    selector: fn() -> std::any::TypeId,
    pub name: &'static str,
    pub map: fn() -> HashMap<String, u64>,
}

impl OffsetProvider {
    pub const fn new<S: Selector>(name: &'static str, map: fn() -> HashMap<String, u64>) -> Self {
        Self {
            selector: std::any::TypeId::of::<S>,
            name,
            map,
        }
    }
    pub fn for_selector<S: Selector>() -> impl Iterator<Item = &'static Self> {
        inventory::iter::<Self>
            .into_iter()
            .filter(|p| (p.selector)() == std::any::TypeId::of::<S>())
    }
}
inventory::collect!(RequiredResolver);

inventory::collect!(OffsetProvider);

/// Declare a typed resolver for an RVA supplied by an offset-map provider.
#[macro_export]
macro_rules! define_offset_resolver {
    ($name:ident) => {
        #[allow(non_camel_case_types)]

        pub struct $name;

        impl ::unchained_macros_core::ResolverDeclaration for $name {
            type Backend = $crate::PatternsleuthResolver<crate::BindingSelector>;

            const NAME: &'static str = stringify!($name);

            const UNRESTRICTED: bool = true;

            const DESCRIPTOR: &'static ::unchained_macros_core::Resolver<Self::Backend> = {
                static DESCRIPTOR: ::unchained_macros_core::Resolver<
                    $crate::PatternsleuthResolver<crate::BindingSelector>,
                > = ::unchained_macros_core::Resolver {
                    name: stringify!($name),
                    implementation: $crate::PatternsleuthResolver::offset(stringify!($name)),
                    filter: None,
                };

                &DESCRIPTOR
            };
        }

        $crate::__private::inventory::submit! {
            <$name as ::unchained_macros_core::ResolverDeclaration>::DESCRIPTOR
                as &dyn $crate::__private::ResolverInfo
        }
    };
}

#[macro_export]
macro_rules! require_resolver {
    ($resolver:path) => {
        $crate::__private::inventory::submit! { $crate::RequiredResolver {
            resolver: <$resolver as ::unchained_macros_core::ResolverDeclaration>::DESCRIPTOR,
        } }
    };
}

pub fn startup_resolvers<S: Selector>(selector: S) -> Result<Vec<&'static ScanRoot>, String> {
    validate_patch_registrations::<PatternsleuthResolver<S>>()?;

    let entries = inventory::iter::<RequiredResolver>
        .into_iter()
        .filter_map(|entry| (entry.resolver as &dyn std::any::Any).downcast_ref::<Resolver<PatternsleuthResolver<S>>>())
        .chain(value_inventory_for::<PatternsleuthResolver<S>>().map(|entry| entry.resolver))
        .chain(binding_inventory_for::<PatternsleuthResolver<S>>().map(|entry| entry.resolver))
        .chain(
            patch_inventory_for::<PatternsleuthResolver<S>>()
                .filter(|entry| entry.supports(selector))
                .map(|entry| entry.resolver),
        );
    unique_roots(
        entries
            .filter(|r| r.supports(selector))
            .filter_map(|r| r.implementation.named.as_ref())
            .collect(),
    )
}

fn unique_roots(mut roots: Vec<&'static ScanRoot>) -> Result<Vec<&'static ScanRoot>, String> {
    roots.sort_by_key(|resolver| resolver.name);

    for pair in roots.windows(2) {
        if pair[0].name == pair[1].name && !std::ptr::eq(pair[0], pair[1]) {
            return Err(format!("Required startup resolver {} is ambiguous", pair[0].name));
        }
    }

    roots.dedup_by_key(|resolver| resolver.name);

    Ok(roots)
}

#[cfg(test)]
mod tests {

    use super::*;

    static FIRST: ScanRoot = ScanRoot {
        name: "First",
        resolve: |_| panic!("selection must not evaluate resolvers"),
    };

    static SECOND: ScanRoot = ScanRoot {
        name: "Second",
        resolve: |_| panic!("selection must not evaluate resolvers"),
    };

    static SHADOW: ScanRoot = ScanRoot {
        name: "First",
        resolve: |_| panic!("selection must not evaluate resolvers"),
    };

    #[test]
    fn selects_only_consumed_roots_once_in_stable_order() {
        let roots = unique_roots(vec![&SECOND, &FIRST, &FIRST]).unwrap();

        assert_eq!(
            roots.iter().map(|root| root.name).collect::<Vec<_>>(),
            ["First", "Second"]
        );

        assert!(unique_roots(vec![]).unwrap().is_empty());
    }

    #[test]
    fn ambiguous_roots_are_errors() {
        assert!(unique_roots(vec![&FIRST, &SHADOW]).err().unwrap().contains("ambiguous"));
    }
}
