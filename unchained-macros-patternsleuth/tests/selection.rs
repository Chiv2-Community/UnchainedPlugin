pub type BindingSelector = Mode;
use unchained_macros_patternsleuth::define_pattern_resolver;
use unchained_macros_patternsleuth::PatternsleuthResolver;

#[unchained_macros_core::resolver_selection_key(require = [Read, Write])]

pub enum Mode {
    Read,
    Write,
    Shared,
}

#[unchained_macros_core::resolver_selection_key]

enum Other {
    Read,
}

#[unchained_macros_core::resolver_selection_key(require = [First])]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum ExistingDerives {
    First = 7,
}

#[unchained_macros_core::resolver_selection_key]
#[derive(Clone)]

enum PartialDerives {
    First,
}

#[test]
fn selection_attribute_preserves_existing_derives_and_discriminants() {
    assert_eq!(ExistingDerives::First as u8, 7);

    assert_eq!(ExistingDerives::First, ExistingDerives::First);

    assert!(PartialDerives::First == PartialDerives::First);

    assert!(<ExistingDerives as unchained_macros_core::Selector>::REQUIRED == [ExistingDerives::First]);
}

define_pattern_resolver!(ReadOnly, {
    Mode::Read: ["AA BB"], Mode::Write: None, Mode::Shared: None,
});

define_pattern_resolver!(WriteOnly, Simple, {
    Mode::Read: None, Mode::Write: ["CC DD"], Mode::Shared: None,
});

define_pattern_resolver!(ReadCall, Call, {
    Mode::Read: ["E8 | ?? ?? ?? ??"], Mode::Write: None, Mode::Shared: None,
});

define_pattern_resolver!(ReadInline, {
    Mode::Read: ["EE FF"], Mode::Write: None, Mode::Shared: None,
}, |ctx, patterns| {
    let matches = ctx.scan(patternsleuth::scanner::Pattern::new(patterns[0]).unwrap()).await;
    patternsleuth::resolvers::ensure_one(matches)
});

define_pattern_resolver!(Unrestricted, ["11 22"]);

use Mode::Read as ReadAlias;

define_pattern_resolver!(AliasedKey, {
    ReadAlias: ["AA BB"], Mode::Write: None,
});

#[test_case::test_matrix(
    [
        ("ReadOnly", Some(Mode::Read)),
        ("WriteOnly", Some(Mode::Write)),
        ("ReadCall", Some(Mode::Read)),
        ("ReadInline", Some(Mode::Read)),
        ("Unrestricted", None),
        ("Unregistered", None),
    ],
    [Mode::Read, Mode::Write, Mode::Shared]
)]

fn restrictions_apply_across_macro_forms((name, restriction): (&str, Option<Mode>), selection: Mode) {
    assert_eq!(
        unchained_macros_core::supports_resolver_for::<PatternsleuthResolver<Mode>>(selection, name),
        restriction.is_none_or(|expected| expected == selection)
    );
}

#[test]
fn required_variants_accept_aliases_and_optional_keys_remain_optional() {
    assert!(<Mode as unchained_macros_core::Selector>::REQUIRED == [Mode::Read, Mode::Write]);

    assert!(unchained_macros_core::supports_resolver_for::<
        PatternsleuthResolver<Mode>,
    >(Mode::Read, "AliasedKey"));

    assert!(!unchained_macros_core::supports_resolver_for::<
        PatternsleuthResolver<Mode>,
    >(Mode::Shared, "AliasedKey"));

    assert!(!unchained_macros_core::supports_resolver_for::<
        PatternsleuthResolver<Mode>,
    >(Mode::Write, "AliasedKey"));
}

#[test]
fn different_enum_types_do_not_match_equal_discriminants() {
    assert_eq!(
        unchained_macros_core::resolver_inventory_for::<PatternsleuthResolver<Other>>().count(),
        0
    );
    assert!(
        unchained_macros_core::resolver_inventory_for::<PatternsleuthResolver<Mode>>().any(|r| r.name == "ReadOnly")
    );
}

inventory::submit! {
    &unchained_macros_core::Resolver {
        name: "Conflicting",
        implementation: unchained_macros_patternsleuth::PatternsleuthResolver::named(patternsleuth::resolvers::NamedResolver { name: "Conflicting", getter: ReadOnly::dyn_resolver }),
        filter: Some(|key: Mode| key == Mode::Read),
    } as &dyn unchained_macros_core::__private::ResolverInfo
}

inventory::submit! {
    &unchained_macros_core::Resolver {
        name: "Conflicting",
        implementation: unchained_macros_patternsleuth::PatternsleuthResolver::named(patternsleuth::resolvers::NamedResolver { name: "Conflicting", getter: ReadOnly::dyn_resolver }),
        filter: Some(|key: Mode| key == Mode::Write),
    } as &dyn unchained_macros_core::__private::ResolverInfo
}

#[test_case::test_case(Mode::Read; "read")]
#[test_case::test_case(Mode::Write; "write")]
#[test_case::test_case(Mode::Shared; "shared")]
fn conflicting_restrictions_fail_closed(selection: Mode) {
    assert!(!unchained_macros_core::supports_resolver_for::<
        PatternsleuthResolver<Mode>,
    >(selection, "Conflicting"));
}
