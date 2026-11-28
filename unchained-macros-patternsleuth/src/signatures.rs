//! Scan algorithms and generated resolver metadata.

pub async fn scan_unique(
    ctx: &patternsleuth::resolvers::AsyncContext<'_>,
    patterns: &[&str],
) -> patternsleuth::resolvers::Result<u64> {
    use patternsleuth::resolvers::{ensure_one, futures::future::join_all, ResolveError};
    let scans = patterns
        .iter()
        .map(|text| {
            patternsleuth::scanner::Pattern::new(text)
                .map(|pattern| ctx.scan(pattern))
                .map_err(|error| ResolveError::new_msg(format!("Invalid byte pattern {text:?}: {error}")))
        })
        .collect::<Result<Vec<_>, _>>()?;
    ensure_one(join_all(scans).await.into_iter().flatten())
}

#[doc(hidden)]
#[macro_export]
macro_rules! __pattern_resolver {
    (@emit_process_inline $name:ident, $body:block) => {{
        let result = $body.map($name);
        if let Err(error) = &result {
            $crate::__private::serror!("Failed to resolve {}: {:?}", stringify!($name), error);
        }

        result
    }};

    (@emit_type $name:ident, $selector:ty, $unrestricted:expr, $filter:expr $(, $entries:expr)?) => {
        #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        #[allow(non_camel_case_types)]
        pub struct $name(pub u64);
        impl ::unchained_macros_core::ResolverDeclaration for $name {
            type Backend = $crate::PatternsleuthResolver<$selector>;
            const NAME: &'static str = stringify!($name);
            const UNRESTRICTED: bool = $unrestricted;
            $(const SELECTIONS: &'static [($selector, bool)] = $entries;)?
            const DESCRIPTOR: &'static ::unchained_macros_core::Resolver<Self::Backend> = {
                static DESCRIPTOR: ::unchained_macros_core::Resolver<$crate::PatternsleuthResolver<$selector>> = ::unchained_macros_core::Resolver {
                    name: stringify!($name),
                    implementation: $crate::PatternsleuthResolver::named(::patternsleuth::resolvers::NamedResolver {
                        name: stringify!($name), getter: $name::dyn_resolver,
                    }),

                    filter: $filter,
                };

                &DESCRIPTOR
            };
        }

        $crate::__private::inventory::submit! {
            <$name as ::unchained_macros_core::ResolverDeclaration>::DESCRIPTOR
                as &dyn $crate::__private::ResolverInfo
        }
    };

    (@emit_header $name:ident) => { $crate::__pattern_resolver!(@emit_header $name, crate::BindingSelector); };
    (@emit_header $name:ident, $selector:ty) => {
        $crate::__pattern_resolver!(@emit_type $name, $selector, true, ::core::option::Option::None);

    };

    ($name:ident, [$($pattern:expr),+ $(,)?]) => {
        $crate::__pattern_resolver!(@emit_header $name);
        ::patternsleuth::resolvers::impl_resolver_singleton!(all, $name, |ctx| async {
            let patterns = [$($pattern),+];
            $crate::__pattern_resolver!(@emit_process_inline $name, { $crate::__private::scan_unique(ctx, &patterns).await })
        });
    };

    ($name:ident, [$($pattern:expr),+ $(,)?], |$ctx:ident, $patterns:ident| $body:block) => {
        $crate::__pattern_resolver!(@emit_header $name);
        ::patternsleuth::resolvers::impl_resolver_singleton!(all, $name, |$ctx| async {
            let $patterns = [$($pattern),+];
            $crate::__pattern_resolver!(@emit_process_inline $name, $body)
        });
    };

    (@enabled None) => { false };
    (@enabled [$($pattern:expr),* $(,)?]) => { true };
    (@patterns None) => { &[] };
    (@patterns [$($pattern:expr),* $(,)?]) => { &[$($pattern),*] };
    (@dictionary_header $name:ident, $enum:ty, {$($key:path: $entry:tt),+}) => {
        const _: () = {
            let keys = [$($key),+];
            keys[0].__unchained_validate_selection(&keys);
        };
        $crate::__pattern_resolver!(@emit_type $name, $enum,
            true $(&& $crate::__pattern_resolver!(@enabled $entry))+,
            Some(|key| $crate::__private::selected_key(key, <$name as ::unchained_macros_core::ResolverDeclaration>::SELECTIONS).is_some()),
            &[$(($key, $crate::__pattern_resolver!(@enabled $entry))),+]);
    };

    (@selected_patterns $name:ident, $patterns:ident, $ctx:ident, $enum:ty, {$($key:path: $entry:tt),+}) => {
        let selector = $crate::__private::context_selector::<$enum>($ctx).await?;
        let key = $crate::__private::selected_key(selector, <$name as ::unchained_macros_core::ResolverDeclaration>::SELECTIONS)
            .ok_or_else(|| ::patternsleuth::resolvers::ResolveError::new_msg(format!("Resolver {} is disabled for the selected key", stringify!($name))))?;
        match key {
            $($key => $patterns.extend_from_slice($crate::__pattern_resolver!(@patterns $entry)),)+
            #[allow(unreachable_patterns)]
            _ => unreachable!("selected_key only returns declared keys"),
        }

    };

    ($name:ident, $enum:ty, {$($key:path: $entry:tt),+ $(,)?}) => {
        $crate::__pattern_resolver!(@dictionary_header $name, $enum, {$($key: $entry),+});
        ::patternsleuth::resolvers::impl_resolver_singleton!(all, $name, |ctx| async {
            let mut patterns = Vec::<&str>::new();
            $crate::__pattern_resolver!(@selected_patterns $name, patterns, ctx, $enum, {$($key: $entry),+});
            $crate::__pattern_resolver!(@emit_process_inline $name, { $crate::__private::scan_unique(ctx, &patterns).await })
        });
    };

    ($name:ident, $enum:ty, {$($key:path: $entry:tt),+ $(,)?}, |$ctx:ident, $patterns:ident| $body:block) => {
        $crate::__pattern_resolver!(@dictionary_header $name, $enum, {$($key: $entry),+});
        ::patternsleuth::resolvers::impl_resolver_singleton!(all, $name, |$ctx| async {
            let mut $patterns = Vec::<&str>::new();
            $crate::__pattern_resolver!(@selected_patterns $name, $patterns, $ctx, $enum, {$($key: $entry),+});
            $crate::__pattern_resolver!(@emit_process_inline $name, $body)
        });
    };

}
