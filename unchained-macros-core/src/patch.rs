//! Patch descriptions, host memory backends, and registration validation.

use crate::registry::PatchInfo;
use crate::{ResolverDeclaration, Selector};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::mem::{align_of, size_of, MaybeUninit};

const fn value_bytes<T: Copy>(value: &T) -> &[MaybeUninit<u8>] {
    // Borrow the representation, including padding, without requiring initialized bytes.
    unsafe { std::slice::from_raw_parts(std::ptr::from_ref(value).cast(), size_of::<T>()) }
}

/// An erased Copy value. Raw copying preserves pointer provenance and padding;
/// backends must not turn potentially uninitialized padding into `&[u8]`.
#[derive(Clone)]

pub struct WriteValue {
    bytes: Cow<'static, [MaybeUninit<u8>]>,
    alignment: usize,
}

impl std::fmt::Debug for WriteValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriteValue")
            .field("size", &self.size())
            .field("alignment", &self.alignment)
            .finish()
    }
}

impl WriteValue {
    pub fn as_ptr(&self) -> *const u8 {
        self.bytes.as_ptr().cast()
    }

    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    pub fn alignment(&self) -> usize {
        self.alignment
    }
}

#[derive(Debug, Clone)]

enum Operation {
    CheckedEdits(unsafe fn(u64) -> Result<Vec<CheckedEdit>, String>),
    Bytes(Cow<'static, [u8]>),
    Nop(usize),
    Write(WriteValue),
}

/// One fixed-length replacement. All expected ranges in a plan are checked before writing.
#[derive(Debug, Clone)]
pub struct CheckedEdit {
    pub offset: u64,
    pub expected: Vec<u8>,
    pub replacement: Vec<u8>,
}

unsafe fn apply_edits(base: u64, edits: &[CheckedEdit], writer: &mut impl PatchWriter) -> Result<(), String> {
    let mut ranges = Vec::new();
    for edit in edits {
        let start = base.checked_add(edit.offset).ok_or("patch address overflow")?;
        let end = start
            .checked_add(edit.expected.len() as u64)
            .ok_or("patch range overflow")?;
        if edit.expected.is_empty() || edit.expected.len() != edit.replacement.len() {
            return Err("invalid edit length".into());
        }
        if ranges.iter().any(|&(lo, hi)| start < hi && lo < end) {
            return Err("overlapping patch edits".into());
        }
        if unsafe { std::slice::from_raw_parts(start as *const u8, edit.expected.len()) } != edit.expected {
            return Err("patch preimage changed".into());
        }
        ranges.push((start, end));
    }
    for (edit, (address, _)) in edits.iter().zip(ranges) {
        unsafe {
            writer.bytes(address, &edit.replacement)?;
        }
    }
    Ok(())
}

/// When the registry applies a patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PatchPhase {
    #[default]
    PreEngineInit,
    PostEngineInit,
}

/// A memory edit relative to a resolved native address.
#[derive(Debug, Clone)]

pub struct Patch {
    phase: PatchPhase,
    deferred_address: std::sync::OnceLock<u64>,
    offset: u64,
    operation: Operation,
}

impl Patch {
    const fn new(offset: u64, operation: Operation) -> Self {
        Self {
            offset,
            operation,
            phase: PatchPhase::PreEngineInit,
            deferred_address: std::sync::OnceLock::new(),
        }
    }

    /// Select the application phase for any operation.
    pub const fn with_phase(mut self, phase: PatchPhase) -> Self {
        self.phase = phase;
        self
    }

    pub const fn bytes(offset: u64, bytes: &'static [u8]) -> Self {
        Self::new(offset, Operation::Bytes(Cow::Borrowed(bytes)))
    }

    pub fn owned_bytes(offset: u64, bytes: Vec<u8>) -> Self {
        Self::new(offset, Operation::Bytes(Cow::Owned(bytes)))
    }

    /// Build checked edits at application time. Offsets are relative to the resolved entry.
    /// # Safety
    /// The builder must return readable executable ranges valid for the lifetime of application.
    pub const unsafe fn checked_edits(build: unsafe fn(u64) -> Result<Vec<CheckedEdit>, String>) -> Self {
        Self::new(0, Operation::CheckedEdits(build))
    }

    pub const fn nop(offset: u64, count: usize) -> Self {
        Self::new(offset, Operation::Nop(count))
    }

    /// Write a Copy value without interpreting its representation as initialized bytes.
    pub fn write<T: Copy + 'static>(offset: u64, value: T) -> Self {
        Self::new(
            offset,
            Operation::Write(WriteValue {
                bytes: Cow::Owned(value_bytes(&value).to_vec()),
                alignment: align_of::<T>(),
            }),
        )
    }

    /// Const form for statics. Copies the referenced value, not its address.
    pub const fn write_ref<T: Copy + Sync + 'static>(offset: u64, value: &'static T) -> Self {
        Self::new(
            offset,
            Operation::Write(WriteValue {
                bytes: Cow::Borrowed(value_bytes(value)),
                alignment: align_of::<T>(),
            }),
        )
    }

    /// Apply through the host's memory-protection/write backend.
    ///
    /// # Safety
    /// The target range must be valid for this edit.
    pub unsafe fn apply<W: PatchWriter>(&self, resolved_address: u64, writer: &mut W) -> Result<(), String> {
        let address = resolved_address
            .checked_add(self.offset)
            .ok_or_else(|| "Patch address overflow".to_string())?;

        match &self.operation {
            Operation::CheckedEdits(build) => unsafe { apply_edits(address, &build(address)?, writer) },
            Operation::Bytes(bytes) => unsafe { writer.bytes(address, bytes) },
            Operation::Nop(count) => unsafe { writer.nop(address, *count) },

            Operation::Write(value) => {
                if address % value.alignment() as u64 != 0 {
                    return Err("Unaligned typed patch address".into());
                }

                unsafe { writer.write(address, value) }
            }
        }
    }
}

/// Host-owned memory protection and write operations.
pub trait PatchWriter {
    /// # Safety
    /// The caller must supply a valid native target range.
    unsafe fn bytes(&mut self, address: u64, bytes: &[u8]) -> Result<(), String>;

    /// # Safety
    /// The caller must supply a valid native instruction range.
    unsafe fn nop(&mut self, address: u64, count: usize) -> Result<(), String>;

    /// # Safety
    /// The destination must be valid, nonoverlapping, and aligned for this value.
    /// Copy raw storage; its padding need not be initialized.
    unsafe fn write(&mut self, address: u64, value: &WriteValue) -> Result<(), String>;
}

#[derive(Debug, PartialEq, Eq)]

pub struct PatchApplication {
    pub name: &'static str,
    pub resolver: &'static str,
    pub applied: bool,
}

#[doc(hidden)]
pub fn validate_patch_coverage<R: ResolverDeclaration>(patches: &[&dyn PatchInfo]) -> Result<(), String> {
    for key in <R::Backend as crate::AddressResolver>::Selector::REQUIRED {
        if R::SELECTIONS
            .iter()
            .find(|(k, _)| k == key)
            .is_none_or(|(_, enabled)| *enabled)
            && !patches.iter().any(|patch| patch.applies_to(key))
        {
            return Err(format!(
                "Patches for resolver {} do not cover required selection {}",
                R::NAME,
                key.name()
            ));
        }
    }

    Ok(())
}

fn validate(patches: &[&dyn PatchInfo]) -> Result<(), String> {
    let mut names = BTreeSet::new();

    let mut groups = BTreeMap::<_, Vec<_>>::new();

    for patch in patches {
        if !names.insert(patch.name()) {
            return Err(format!("Duplicate patch name {}", patch.name()));
        }

        groups
            .entry((patch.resolver().backend(), patch.resolver().name()))
            .or_default()
            .push(*patch);
    }

    for group in groups.values() {
        if group
            .iter()
            .any(|patch| patch.resolver().identity() != group[0].resolver().identity())
        {
            return Err(format!(
                "Patches reference different descriptors for resolver {}",
                group[0].resolver().name()
            ));
        }

        for patch in group {
            patch.validate_group(group)?;
        }
    }

    Ok(())
}

/// Validate unique patch names and required coverage across each resolver's group.
/// Validation does not evaluate conditions or write memory.
pub fn validate_patch_registrations<R: crate::AddressResolver>() -> Result<(), String> {
    validate(
        &crate::patch_inventory_for::<R>()
            .map(|p| p as &dyn PatchInfo)
            .collect::<Vec<_>>(),
    )
}

/// Validate registrations and resolve every applicable target before the first write.
///
/// # Safety
/// Each resolved address and resulting edit must satisfy its native contract.
/// Earlier writes are not rolled back if a later writer call fails.
/// Host-owned state prevents successful edits from running again during retries.
#[derive(Default)]

pub struct PatchState {
    completed: BTreeSet<&'static str>,
}

impl PatchState {
    /// Apply enabled, previously resolved late patches for this backend once per session.
    /// # Safety
    /// Run after engine initialization on the game thread with callers quiescent.
    pub unsafe fn finish_engine_init_for<R: crate::AddressResolver>(
        &mut self,
        writer: &mut impl PatchWriter,
    ) -> Vec<(&'static str, Result<(), String>)> {
        crate::patch_inventory_for::<R>()
            .filter_map(|reg| {
                if reg.patch.phase != PatchPhase::PostEngineInit {
                    return None;
                }
                let base = *reg.patch.deferred_address.get()?;
                self.completed
                    .insert(reg.name)
                    .then(|| (reg.name, unsafe { reg.patch.apply(base, writer) }))
            })
            .collect()
    }
}

/// # Safety
/// Each resolved address and edit must satisfy its native contract.
/// Keep one state for the initialization session; serialize calls with that state.
pub unsafe fn apply_patches_for<R: crate::AddressResolver, W: PatchWriter>(
    context: &R::Context,
    selector: R::Selector,
    writer: &mut W,
    state: &mut PatchState,
) -> Result<Vec<PatchApplication>, String> {
    validate_patch_registrations::<R>()?;

    let selected = crate::patch_inventory_for::<R>()
        .filter(|patch| patch.supports(selector) && !state.completed.contains(patch.name))
        .map(|patch| {
            if !patch.resolver.supports(selector) {
                return Err(format!(
                    "Patch {} targets unavailable resolver {}",
                    patch.name, patch.resolver.name
                ));
            }

            if !crate::isolate_observer(patch.condition).unwrap_or(false) {
                return Ok((patch, None));
            }
            let address = unsafe { patch.resolver.implementation.resolve(context) }
                .map_err(|error| {
                    format!(
                        "No address for patch {} resolver {}: {error}",
                        patch.name, patch.resolver.name
                    )
                })?
                .get() as u64;

            Ok((patch, Some(address)))
        })
        .collect::<Result<Vec<_>, String>>()?;

    let mut results = Vec::new();
    for (patch, address) in selected {
        if let Some(base) = address {
            if patch.patch.phase == PatchPhase::PostEngineInit {
                if *patch.patch.deferred_address.get_or_init(|| base) != base {
                    return Err(format!("Deferred patch {} resolved to a different address", patch.name));
                }
                continue;
            }
            unsafe { patch.patch.apply(base, writer) }.map_err(|e| format!("Patch {}: {e}", patch.name))?;
        }
        state.completed.insert(patch.name);
        results.push(PatchApplication {
            name: patch.name,
            resolver: patch.resolver.name,
            applied: address.is_some(),
        });
    }
    Ok(results)
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::ResolverDeclaration;

    #[test]
    fn stale_second_edit_rejects_the_whole_plan_before_writing() {
        struct NoWrites;
        impl PatchWriter for NoWrites {
            unsafe fn bytes(&mut self, _: u64, _: &[u8]) -> Result<(), String> {
                panic!("partial write")
            }
            unsafe fn nop(&mut self, _: u64, _: usize) -> Result<(), String> {
                unreachable!()
            }
            unsafe fn write(&mut self, _: u64, _: &WriteValue) -> Result<(), String> {
                unreachable!()
            }
        }
        let bytes = [1u8, 2];
        let edit = |offset, expected| CheckedEdit {
            offset,
            expected: vec![expected],
            replacement: vec![9],
        };
        let error =
            unsafe { apply_edits(bytes.as_ptr() as u64, &[edit(0, 1), edit(1, 3)], &mut NoWrites) }.unwrap_err();
        assert!(error.contains("preimage"));
    }

    struct Mock;

    impl crate::AddressResolver for Mock {
        type Selector = Key;
        type Context = ();

        unsafe fn resolve(&self, _: &()) -> Result<std::num::NonZeroUsize, String> {
            panic!("validation must not resolve")
        }
    }

    type PatchRegistration = crate::PatchRegistration<Mock>;

    #[derive(Clone, Copy, PartialEq, Eq)]

    enum Key {
        First,
        Second,
    }

    impl Selector for Key {
        const REQUIRED: &'static [Self] = &[Self::First, Self::Second];

        fn name(self) -> &'static str {
            match self {
                Self::First => "First",
                Self::Second => "Second",
            }
        }
    }

    struct Both;

    impl ResolverDeclaration for Both {
        type Backend = Mock;

        const NAME: &'static str = "Both";

        const UNRESTRICTED: bool = true;

        const DESCRIPTOR: &'static crate::Resolver<Mock> = &BOTH;
    }

    struct FirstOnly;

    impl ResolverDeclaration for FirstOnly {
        type Backend = Mock;

        const NAME: &'static str = "FirstOnly";

        const UNRESTRICTED: bool = false;

        const DESCRIPTOR: &'static crate::Resolver<Mock> = &FIRST_DESCRIPTOR;

        const SELECTIONS: &'static [(Key, bool)] = &[(Key::First, true), (Key::Second, false)];
    }

    static BOTH: crate::Resolver<Mock> = crate::Resolver {
        name: "Both",
        implementation: Mock,
        filter: None,
    };

    static FIRST_DESCRIPTOR: crate::Resolver<Mock> = crate::Resolver {
        name: "FirstOnly",
        implementation: Mock,
        filter: None,
    };

    static OTHER: crate::Resolver<Mock> = crate::Resolver {
        name: "Other",
        implementation: Mock,
        filter: None,
    };

    static NAMESAKE: crate::Resolver<Mock> = crate::Resolver {
        name: "Both",
        implementation: Mock,
        filter: None,
    };

    static EDIT: Patch = Patch::nop(0, 1);

    fn first(key: Key) -> bool {
        key == Key::First
    }

    fn second(key: Key) -> bool {
        key == Key::Second
    }

    fn both(group: &[&dyn PatchInfo]) -> Result<(), String> {
        validate_patch_coverage::<Both>(group)
    }

    static FIRST: PatchRegistration = PatchRegistration {
        name: "first",
        resolver: &BOTH,
        condition: || true,
        patch: &EDIT,
        applies_to: first,
        validate_group: both,
    };

    static SECOND: PatchRegistration = PatchRegistration {
        name: "second",
        resolver: &BOTH,
        condition: || true,
        patch: &EDIT,
        applies_to: second,
        validate_group: both,
    };

    static FIRST_ONLY: PatchRegistration = PatchRegistration {
        name: "only_first",
        resolver: &FIRST_DESCRIPTOR,
        condition: || true,
        patch: &EDIT,
        applies_to: first,

        validate_group: validate_patch_coverage::<FirstOnly>,
    };

    static DUPLICATE: PatchRegistration = PatchRegistration {
        name: "first",
        resolver: &BOTH,
        condition: || true,
        patch: &EDIT,
        applies_to: second,
        validate_group: both,
    };

    static OTHER_RESOLVER: PatchRegistration = PatchRegistration {
        name: "other",
        resolver: &OTHER,
        condition: || true,
        patch: &EDIT,
        applies_to: second,
        validate_group: both,
    };

    static CONFLICTING_DESCRIPTOR: PatchRegistration = PatchRegistration {
        name: "namesake",
        resolver: &NAMESAKE,
        condition: || true,
        patch: &EDIT,
        applies_to: second,

        validate_group: both,
    };

    #[test_case::test_case(&[&FIRST], Some("required selection Second"); "missing enabled selection")]
    #[test_case::test_case(&[&FIRST, &SECOND], None; "different patch names jointly cover resolver")]
    #[test_case::test_case(&[&FIRST_ONLY], None; "resolver disables second selection")]
    #[test_case::test_case(&[&FIRST, &DUPLICATE], Some("Duplicate patch name first"); "duplicate names")]
    #[test_case::test_case(&[&FIRST, &OTHER_RESOLVER], Some("required selection Second"); "other resolver does not supply coverage")]
    #[test_case::test_case(&[&FIRST, &CONFLICTING_DESCRIPTOR], Some("different descriptors"); "namesake descriptor does not supply coverage")]
    fn coverage_is_grouped_by_resolver(patches: &[&PatchRegistration], expected: Option<&str>) {
        let patches: Vec<&dyn PatchInfo> = patches.iter().map(|patch| *patch as &dyn PatchInfo).collect();

        match expected {
            Some(message) => assert!(validate(&patches).unwrap_err().contains(message)),
            None => validate(&patches).unwrap(),
        }
    }
}
