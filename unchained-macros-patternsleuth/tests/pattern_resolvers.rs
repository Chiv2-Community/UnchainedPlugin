pub type BindingSelector = Flavor;
mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use support::{image, Flavor, TEXT};
use unchained_macros_patternsleuth::define_pattern_resolver;
use unchained_macros_patternsleuth::SelectorContextExt;

static PATTERN_EVALUATIONS: AtomicUsize = AtomicUsize::new(0);

static BODY_EVALUATIONS: AtomicUsize = AtomicUsize::new(0);

fn shared_pattern() -> &'static str {
    PATTERN_EVALUATIONS.fetch_add(1, Ordering::SeqCst);

    "11 22"
}

define_pattern_resolver!(Unique, ["AA BB", "11 22"]);
define_pattern_resolver!(Malformed, ["not hex"]);

#[test]
fn invalid_byte_pattern_returns_a_resolver_error() {
    let error = image(&[]).resolve(Malformed::resolver()).unwrap_err().to_string();
    assert!(error.contains("Malformed") && error.contains("not hex"), "{error}");
}

mod nested {

    use super::support::Flavor;
    use unchained_macros_patternsleuth::define_pattern_resolver;

    #[unchained_macros_core::resolver_selection_key(fallback = Declared)]

    pub enum Fallback {
        Missing,
        Declared,
    }

    define_pattern_resolver!(Dictionary, {
        Flavor::First: ["AA BB"],
        Flavor::Second: ["CC DD"],
        Flavor::Shared: ["11 22"],
    });

    define_pattern_resolver!(InlineDictionary, {
        Flavor::First: ["AA BB"],
        Flavor::Second: ["CC DD"],
        Flavor::Shared: ["11 22"],
    }, |_ctx, patterns| { Ok(patterns.len() as u64) });

    define_pattern_resolver!(FallbackPattern, {
        Fallback::Declared: ["11 22"],
    });

    define_pattern_resolver!(Disabled, {
        Flavor::First: None,
        Flavor::Second: [super::shared_pattern()],
        Flavor::Shared: [super::shared_pattern()],
    });

    define_pattern_resolver!(DisabledInline, {
        Flavor::First: None,
        Flavor::Second: [super::shared_pattern()],
        Flavor::Shared: [super::shared_pattern()],
    }, |_ctx, patterns| {
        super::BODY_EVALUATIONS.fetch_add(1, super::Ordering::SeqCst);
        Ok(patterns.len() as u64)
    });

    define_pattern_resolver!(AllDisabled, {
        Flavor::First: None, Flavor::Second: None,
    });

    define_pattern_resolver!(AllDisabledInline, {
        Flavor::First: None, Flavor::Second: None,
    }, |_ctx, patterns| { Ok(patterns.len() as u64) });
}

#[test]
fn all_none_dictionaries_compile_and_cannot_resolve() {
    let image = image(&[]);

    assert!(Flavor::First
        .eval(&image, |ctx| Box::pin(async {
            ctx.resolve(nested::AllDisabled::resolver()).await
        }))
        .unwrap_err()
        .to_string()
        .contains("disabled"));

    assert!(Flavor::First
        .eval(&image, |ctx| Box::pin(async {
            ctx.resolve(nested::AllDisabledInline::resolver()).await
        }))
        .unwrap_err()
        .to_string()
        .contains("disabled"));
}

#[test_case::test_case(Flavor::First, false; "none overrides fallback patterns")]
#[test_case::test_case(Flavor::Second, true; "explicit list stays enabled")]
fn disabled_keys_skip_pattern_construction_and_inline_bodies(flavor: Flavor, enabled: bool) {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    PATTERN_EVALUATIONS.store(0, Ordering::SeqCst);
    BODY_EVALUATIONS.store(0, Ordering::SeqCst);

    assert_eq!(
        unchained_macros_core::supports_resolver_for::<unchained_macros_patternsleuth::PatternsleuthResolver<Flavor>>(
            flavor, "Disabled"
        ),
        enabled
    );

    assert_eq!(
        unchained_macros_core::supports_resolver_for::<unchained_macros_patternsleuth::PatternsleuthResolver<Flavor>>(
            flavor,
            "DisabledInline"
        ),
        enabled
    );

    let image = image(&[]);

    let standard = flavor.eval(&image, |ctx| {
        Box::pin(async { ctx.resolve(nested::Disabled::resolver()).await })
    });

    let inline = flavor.eval(&image, |ctx| {
        Box::pin(async { ctx.resolve(nested::DisabledInline::resolver()).await })
    });

    if enabled {
        assert_eq!(standard.unwrap().0, TEXT);

        assert_eq!(inline.unwrap().0, 1);
    } else {
        assert!(standard.unwrap_err().to_string().contains("disabled"));

        assert!(inline.unwrap_err().to_string().contains("disabled"));
    }

    assert_eq!(PATTERN_EVALUATIONS.load(Ordering::SeqCst), if enabled { 2 } else { 0 });

    assert_eq!(BODY_EVALUATIONS.load(Ordering::SeqCst), usize::from(enabled));
}

#[test]
fn patterns_must_resolve_to_one_unique_address() {
    assert_eq!(image(&[]).resolve(Unique::resolver()).unwrap().0, TEXT);
    assert!(image(&[0x10]).resolve(Unique::resolver()).is_err());
}

#[test_case::test_case(Flavor::First, Some(TEXT + 0x10); "first only")]
#[test_case::test_case(Flavor::Second, None; "failed scan does not fall back")]
#[test_case::test_case(Flavor::Shared, Some(TEXT); "explicit fallback key")]
fn selection_dictionary_uses_first_declared_key(flavor: Flavor, expected: Option<u64>) {
    let image = image(&[0x10]);

    assert_eq!(
        flavor
            .eval(&image, |ctx| Box::pin(async {
                ctx.resolve(nested::InlineDictionary::resolver()).await
            }))
            .unwrap()
            .0,
        1
    );

    let result = flavor.eval(&image, |ctx| {
        Box::pin(async { ctx.resolve(nested::Dictionary::resolver()).await })
    });

    match expected {
        Some(address) => assert_eq!(result.unwrap().0, address),
        None => assert!(result.is_err()),
    }

    assert_eq!(
        nested::Fallback::Missing
            .eval(&image, |ctx| Box::pin(async {
                ctx.resolve(nested::FallbackPattern::resolver()).await
            }))
            .unwrap()
            .0,
        TEXT
    );
}
