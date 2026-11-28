#[path = "support/image.rs"]
mod fixture;
use fixture::{image, TEXT};
use unchained_macros_patternsleuth::{
    define_pattern_resolver, require_resolver, startup_resolvers, SelectorContextExt,
};

#[unchained_macros_core::resolver_selection_key(fallback = Other)]
pub enum Store {
    Steam,
    Egs,
    Other,
}
#[unchained_macros_core::resolver_selection_key]
pub enum Mode {
    Steam,
}

define_pattern_resolver!(ByStore, {Store::Steam: ["AA BB"], Store::Other: ["11 22"]});
define_pattern_resolver!(ByMode, {Mode::Steam: ["11 22"]});
require_resolver!(ByStore);
require_resolver!(ByMode);

#[test]
fn independent_selector_types_have_disjoint_roots_and_contexts() {
    let image = image(&[0x10]);
    assert_eq!(
        startup_resolvers(Store::Steam)
            .unwrap()
            .iter()
            .map(|r| r.name)
            .collect::<Vec<_>>(),
        ["ByStore"]
    );
    assert_eq!(
        startup_resolvers(Mode::Steam)
            .unwrap()
            .iter()
            .map(|r| r.name)
            .collect::<Vec<_>>(),
        ["ByMode"]
    );
    let scan = |s: Store| {
        s.eval(&image, |ctx| {
            Box::pin(async { ctx.resolve(ByStore::resolver()).await.unwrap().0 })
        })
    };
    assert_eq!(scan(Store::Steam), TEXT + 0x10);
    assert_eq!(scan(Store::Egs), TEXT);
    assert!(Mode::Steam.eval(&image, |ctx| Box::pin(async {
        ctx.resolve(ByStore::resolver()).await.is_err()
    })));
}
