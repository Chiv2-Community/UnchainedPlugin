pub type BindingSelector = Key;
use std::collections::HashMap;
use unchained_macros_core::{
    apply_patches_for, register_patch, validate_patch_registrations, Patch, PatchRegistration, PatchState, PatchWriter,
};

use unchained_macros_patternsleuth::define_pattern_resolver;
use unchained_macros_patternsleuth::{PatternsleuthResolver, ScanContext};

#[unchained_macros_core::resolver_selection_key(require = [First, Second])]

pub enum Key {
    First,
    Second,
    Optional,
}

define_pattern_resolver!(Universal, ["AA BB"]);

define_pattern_resolver!(RootOnly, ["AA BB"]);

define_pattern_resolver!(Conditional, ["AA BB"]);

define_pattern_resolver!(Restricted, {
    Key::First: ["AA BB"], Key::Second: None, Key::Optional: None,
});

#[register_patch(Universal)]

static SHARED: Patch = Patch::bytes(1, &[0x77]);

#[register_patch(Universal)]
static LATE: Patch = Patch::bytes(8, &[0x99]).with_phase(unchained_macros_core::PatchPhase::PostEngineInit);

#[register_patch(Universal, Key::First)]

static FIRST: Patch = Patch::bytes(2, &[0xAA]);

#[register_patch(Universal, Key::Second)]

static SECOND: Patch = Patch::bytes(2, &[0xBB]);

#[register_patch(Restricted, Key::First)]

static ONLY_FIRST: Patch = Patch::nop(3, 2);

#[register_patch(RootOnly, Key::First, || false)]

static ROOT_FIRST: Patch = Patch::bytes(0, &[1]);

#[register_patch(RootOnly, Key::Second, || false)]

static ROOT_SECOND: Patch = Patch::bytes(0, &[2]);

#[register_patch(Conditional, || false)]

static CONDITIONAL: Patch = Patch::bytes(0, &[0xEE]);

use Universal as ImportedResolver;

#[register_patch(ImportedResolver)]

static ALIAS: Patch = Patch::bytes(4, &[0x88]);

#[register_patch(Universal)]

static FLOAT_WRITE: Patch = Patch::write_ref(2, &1.5f32);

#[register_patch(Universal)]

static WORD_WRITE: Patch = Patch::write_ref(2, &0x12345678u32);

#[derive(Default)]

struct Writer(Vec<(u64, Vec<u8>)>);

impl PatchWriter for Writer {
    unsafe fn bytes(&mut self, address: u64, bytes: &[u8]) -> Result<(), String> {
        self.0.push((address, bytes.to_vec()));

        Ok(())
    }

    unsafe fn nop(&mut self, address: u64, count: usize) -> Result<(), String> {
        self.0.push((address, vec![0x90; count]));

        Ok(())
    }

    unsafe fn write(&mut self, address: u64, value: &unchained_macros_core::WriteValue) -> Result<(), String> {
        // This fixture records initialized scalar values only.
        let bytes = unsafe { std::slice::from_raw_parts(value.as_ptr(), value.size()) };

        self.0.push((address, bytes.to_vec()));

        Ok(())
    }
}

fn registration(name: &str) -> &'static PatchRegistration<PatternsleuthResolver<Key>> {
    unchained_macros_core::patch_inventory_for::<unchained_macros_patternsleuth::PatternsleuthResolver<Key>>()
        .find(|patch| patch.name == name)
        .unwrap()
}

#[test]
fn patch_names_are_independent_of_resolver_names() {
    assert_eq!(registration("ALIAS").resolver.name, "Universal");

    assert_eq!(registration("SHARED").resolver.name, "Universal");

    assert!(std::ptr::eq(
        registration("ALIAS").resolver,
        registration("SHARED").resolver
    ));

    assert!(std::ptr::eq(
        registration("ALIAS").resolver,
        <Universal as unchained_macros_core::ResolverDeclaration>::DESCRIPTOR
    ));

    let mut writer = Writer::default();

    unsafe {
        registration("SHARED").patch.apply(100, &mut writer).unwrap();

        registration("SECOND").patch.apply(200, &mut writer).unwrap();

        registration("ONLY_FIRST").patch.apply(300, &mut writer).unwrap();
    }

    assert_eq!(writer.0, [(101, vec![0x77]), (202, vec![0xBB]), (303, vec![0x90; 2]),]);
}

#[test_case::test_case(Key::First, true; "first")]
#[test_case::test_case(Key::Second, true; "second")]
#[test_case::test_case(Key::Optional, false; "optional has no patch consumer")]
fn scan_roots_follow_selectors_even_for_disabled_patches(key: Key, root_required: bool) {
    validate_patch_registrations::<PatternsleuthResolver<Key>>().unwrap();

    let roots = unchained_macros_patternsleuth::startup_resolvers(key).unwrap();

    assert_eq!(roots.iter().any(|resolver| resolver.name == "RootOnly"), root_required);

    assert!((registration("SHARED").applies_to)(key));

    assert_eq!((registration("ONLY_FIRST").applies_to)(key), key == Key::First);

    assert!(unchained_macros_core::supports_resolver_for::<PatternsleuthResolver<Key>>(key, "Universal"));
}

#[test_case::test_case(Key::First; "first")]
#[test_case::test_case(Key::Second; "second")]
#[test_case::test_case(Key::Optional; "optional")]
fn registered_application_selects_named_patches_and_preserves_conditions(key: Key) {
    let offsets = HashMap::from([
        ("Universal".into(), 10),
        ("RootOnly".into(), 20),
        ("Restricted".into(), 40),
    ]);

    let mut writer = Writer::default();

    let results = unsafe {
        apply_patches_for::<PatternsleuthResolver<Key>, _>(
            &ScanContext::new(1000, &offsets),
            key,
            unchained_macros_core::PatchPhase::PreEngineInit,
            &mut writer,
            &mut PatchState::default(),
        )
    }
    .unwrap();

    assert!(results.iter().any(|result| result.name == "SHARED" && result.applied));

    assert!(results
        .iter()
        .any(|result| result.name == "CONDITIONAL" && !result.applied));

    assert_eq!(
        results.iter().any(|result| result.name == "ONLY_FIRST"),
        key == Key::First
    );

    assert_eq!(writer.0.contains(&(1012, vec![0xBB])), key == Key::Second);

    assert!(writer.0.contains(&(1011, vec![0x77])));

    assert!(writer.0.contains(&(1012, 1.5f32.to_ne_bytes().to_vec())));

    assert!(writer.0.contains(&(1012, 0x12345678u32.to_ne_bytes().to_vec())));

    assert!(!writer.0.iter().any(|(address, _)| *address == 1020));
}

#[test]
fn missing_addresses_fail_before_writes() {
    let mut writer = Writer::default();

    let key = Key::First;

    let error = unsafe {
        apply_patches_for::<PatternsleuthResolver<Key>, _>(
            &ScanContext::new(1000, &HashMap::new()),
            key,
            unchained_macros_core::PatchPhase::PreEngineInit,
            &mut writer,
            &mut PatchState::default(),
        )
    }
    .unwrap_err();

    assert!(error.contains("No address for patch"), "{error}");

    assert!(writer.0.is_empty());
}

#[test]
fn post_phase_only_resolves_its_targets_and_writes_once() {
    use unchained_macros_core::PatchPhase;
    // Restricted is required in the pre pass but absent here.
    let context = ScanContext::new(1000, &HashMap::from([("Universal".into(), 10)]));
    let mut state = PatchState::default();
    let mut writer = Writer::default();
    for _ in 0..2 {
        unsafe {
            apply_patches_for::<PatternsleuthResolver<Key>, _>(
                &context,
                Key::First,
                PatchPhase::PostEngineInit,
                &mut writer,
                &mut state,
            )
        }
        .unwrap();
    }
    assert_eq!(writer.0, [(1018, vec![0x99])]);
}

#[test]
fn relative_address_overflow_never_writes() {
    let mut writer = Writer::default();
    assert!(unsafe { Patch::bytes(1, &[1]).apply(u64::MAX, &mut writer) }.is_err());
    assert!(writer.0.is_empty());
}
