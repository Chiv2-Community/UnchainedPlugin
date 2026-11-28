pub type BindingSelector = ();
use binary_bloodhound::BinaryMatcher;
use object::SectionKind;
use patternsleuth::{
    image::{pe::PEImage, Image, ImageType},
    Memory, NamedMemorySection,
};

use std::sync::atomic::{AtomicUsize, Ordering};
use unchained_macros_core::{bind_resolved_func, bind_resolved_value};
use unchained_macros_patternsleuth::{define_custom_resolver, define_pattern_resolver};

static DEPENDENCIES: AtomicUsize = AtomicUsize::new(0);

static SIDE_EFFECTS: AtomicUsize = AtomicUsize::new(0);

define_custom_resolver!(
    Dependency,
    BinaryMatcher::from_sync(|()| {
        DEPENDENCIES.fetch_add(1, Ordering::SeqCst);

        Ok(vec![0x1000])
    })
    .ensure_one()
);

define_custom_resolver!(BoundFixture, delegate Dependency);

define_custom_resolver!(
    UnusedFixture,
    BinaryMatcher::from_sync(|()| { panic!("unconsumed declarations must not run") }).ensure_one()
);

define_custom_resolver!(SideEffectFixture, {
    SIDE_EFFECTS.fetch_add(1, Ordering::SeqCst);
    BinaryMatcher::address(0x2000).ensure_one()
});
use SideEffectFixture as SideEffectAlias;
unchained_macros_patternsleuth::require_resolver!(SideEffectAlias);

define_pattern_resolver!(ValueFixture, ["AA BB"]);

define_pattern_resolver!(PatchFixture, ["AA BB"]);

define_pattern_resolver!(MethodResolver, ["AA BB"]);

unchained_macros_patternsleuth::define_offset_resolver!(GetPost_MethodFixture);

unchained_macros_patternsleuth::define_offset_resolver!(GetPost_Fixture);

struct MethodFixture;

#[unchained_macros_core::runtime_bindings]

impl MethodFixture {
    #[bind_resolved_func(MethodResolver)]
    pub unsafe fn call() {}

    #[bind_resolved_func(GetPost_MethodFixture)]
    pub unsafe fn request() {}

    #[cfg(any())]
    #[bind_resolved_func(MissingDisabledMethod)]
    pub unsafe fn disabled() {}
}

#[bind_resolved_func(BoundFixture)]
unsafe fn bound() {}

#[bind_resolved_func(BoundFixture)]
unsafe fn alias() {}

#[bind_resolved_value(ValueFixture, Address)]
unsafe fn value() -> *mut u64 {}

#[bind_resolved_func(GetPost_Fixture)]
unsafe fn request() {}

#[unchained_macros_core::register_patch(PatchFixture)]

static FIXTURE_PATCH: unchained_macros_core::Patch = unchained_macros_core::Patch::nop(0, 1);

// Simulate an upstream resolver with the same key as our native declaration.
mod upstream {

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]

    pub struct BoundFixture(pub u64);

    patternsleuth::resolvers::impl_resolver_singleton!(all, BoundFixture, |_ctx| async {
        panic!("the upstream namesake must not run")
    });

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]

    pub struct ExternalFixture(pub u64);

    patternsleuth::resolvers::impl_resolver_singleton!(all, ExternalFixture, |_ctx| async { Ok(Self(0x3000)) });
}

define_custom_resolver!(ExternalFixture, delegate upstream::ExternalFixture);

#[bind_resolved_func(ExternalFixture)]
unsafe fn external() {}

#[cfg(any())]
#[bind_resolved_func(MissingDisabledFixture)]
unsafe fn disabled() {}

#[test]
fn only_consumers_and_explicit_roots_run_with_shared_transitive_dependencies() {
    let roots = unchained_macros_patternsleuth::startup_resolvers(()).unwrap();

    let names: Vec<_> = roots.iter().map(|root| root.name).collect();

    assert_eq!(
        names,
        [
            "BoundFixture",
            "ExternalFixture",
            "MethodResolver",
            "PatchFixture",
            "SideEffectFixture",
            "ValueFixture"
        ]
    );

    let image = Image::from_memory(
        0x1000,
        Memory::from_sections(vec![NamedMemorySection::new(
            ".text".into(),
            0x1000,
            SectionKind::Text,
            vec![0xAA, 0xBB],
        )]),
        ImageType::PEImage(PEImage {
            exception_directory_range: 0..0,
            exception_children_cache: Default::default(),
        }),
    );

    use unchained_macros_patternsleuth::SelectorContextExt;
    let results = ().resolve_many(&image, &roots);

    assert_eq!(
        results.into_iter().collect::<Result<Vec<_>, _>>().unwrap(),
        [0x1000, 0x3000, 0x1000, 0x1000, 0x2000, 0x1000]
    );

    assert_eq!(DEPENDENCIES.load(Ordering::SeqCst), 1);

    assert_eq!(SIDE_EFFECTS.load(Ordering::SeqCst), 1);

    // Keep the synthetic binding declarations reachable without invoking native code.
    let _ = (
        bound,
        alias,
        value,
        request,
        external,
        MethodFixture::call,
        MethodFixture::request,
    );
}
