#![doc = include_str!("../README.md")]

pub use unchained_macros_kismet_impl::kismet_runtime_bindings;

mod context;
mod exec_binding;
mod interface;
pub mod observation;
pub mod rpc;
pub mod schema;

pub use context::KismetContext;
pub use exec_binding::{DummyExecTarget, KismetExecResolver};
pub use rpc::LiveThunkAddress;
use std::{
    num::NonZeroUsize,
    ops::RangeInclusive,
    sync::{Mutex, OnceLock},
};

pub type DummyDispatch =
    unsafe fn(*mut std::ffi::c_void, &[schema::Parameter], &[usize], observation::EntryCallback) -> bool;

/// Read a byte offset from a concrete singleton's native interface vtable.
pub type InterfaceSlot = unsafe fn(usize) -> Result<usize, String>;

/// Copied UFunction metadata; the exec address is raw storage, not a Rust fn value.
#[derive(Clone, Copy, Debug)]
pub struct FunctionMetadata {
    pub is_native: bool,
    pub is_static: bool,
    pub network: NetworkRole,
    pub exec_thunk: LiveThunkAddress,
    /// Includes the return parameter, when present.
    pub num_parms: u8,
    /// `u16::MAX` means there is no return parameter.
    pub return_value_offset: u16,
}

/// Network dispatch flags copied from the UFunction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkRole {
    Local,
    Rpc { with_validation: bool },
    InvalidDirection,
}

/// Layout-specific access to the host's native reflection model.
///
/// # Safety
/// Implementations must return accurate metadata for the requested owner/member.
/// Non-null exec addresses must remain valid in the module supplied to KismetContext.
pub unsafe trait Reflection {
    /// Find a UFunction on the class or its superclasses and copy its metadata.
    ///
    /// # Safety
    /// Call on the game thread after the host's reflection prerequisites are ready.
    unsafe fn find_function(&self, owner: &str, member: &str) -> Result<FunctionMetadata, String>;

    /// For reflected interfaces, supply a checked slot reader instead of using the
    /// class default object. All calls must use the same concrete implementation.
    fn interface_reader(&self, _owner: &str) -> Option<InterfaceSlot> {
        None
    }

    /// Find native sending wrappers for the selected RPCs (member name → reflected owner).
    /// Return image-relative entry offsets, keyed by member. Do not return exec or implementation entries.
    /// # Safety
    /// Called on the game thread after reflection is ready. `image` describes the main executable
    /// loaded at `module_base`; the image's preferred base may differ.
    unsafe fn rpc_sender_offsets(
        &self,
        _image: &patternsleuth::image::Image<'_>,
        _module_base: usize,
        _members: &std::collections::BTreeMap<&'static str, &'static str>,
    ) -> Result<rpc::RpcSenderOffsets, String> {
        Err("Reflection adapter does not provide RPC senders".into())
    }

    /// Read a verified primary-vtable slot from the reflected class default object.
    /// # Safety
    /// `slot` must be an aligned, in-bounds byte offset for this concrete class.
    unsafe fn default_object_slot(&self, _owner: &str, _slot: usize) -> Result<usize, String> {
        Err("No adapter for reading the class default object’s vtable".into())
    }

    /// Return metadata and parameter layout from the same reflected UFunction.
    ///
    /// # Safety
    /// The same game-thread/readiness contract as `find_function` applies.
    unsafe fn find_exec_schema(
        &self,
        _owner: &str,
        _member: &str,
    ) -> Result<(FunctionMetadata, schema::FunctionSchema), String> {
        Err("Reflection adapter does not provide exec observation schemas".into())
    }
}

impl LiveThunkAddress {
    fn nonzero(self) -> Result<NonZeroUsize, String> {
        NonZeroUsize::new(self.0).ok_or_else(|| "Reflected exec thunk is null".into())
    }
}

impl FunctionMetadata {
    fn returns_value(&self) -> bool {
        self.return_value_offset != u16::MAX
    }

    fn arguments(&self) -> Result<u8, String> {
        if !self.is_native {
            return Err("Reflected function is not native. Remove its native binding; use ProcessEvent to invoke its UFunction.".into());
        }

        self.exec_thunk.nonzero()?;

        self.num_parms
            .checked_sub(u8::from(self.returns_value()))
            .ok_or_else(|| "Invalid reflected parameter count".into())
    }
}

pub struct KismetReflectionResolver<S = ()> {
    marker: std::marker::PhantomData<S>,
    pub owner: &'static str,
    pub member: &'static str,
    target: BindingTarget,
    signature: Option<MethodSignature>,
    address: OnceLock<NonZeroUsize>,
    lock: Mutex<()>,
}

struct MethodSignature {
    is_static: bool,
    arity: RangeInclusive<usize>,
    returns_value: bool,
    rpc_validation: Option<bool>,
}

#[derive(Clone, Copy)]
enum BindingTarget {
    Native,
    Instance,
    Exec,
    Sender,
    Discover(VirtualMethod),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VirtualMethod {
    Implementation,
    Validator,
}

impl<S> KismetReflectionResolver<S> {
    fn validate(&self, function: &FunctionMetadata) -> Result<u8, String> {
        let arguments = function.arguments()?;
        let signature = self.signature.as_ref();
        let requires_instance = matches!(self.target, BindingTarget::Instance | BindingTarget::Discover(_))
            || signature.is_some_and(|sig| !sig.is_static);
        if function.is_static && requires_instance {
            return Err("Static native method. Remove the self parameter and any #[rpc] attribute.".into());
        }
        let Some(sig) = signature else { return Ok(arguments) };
        if sig.is_static && !function.is_static {
            return Err("Instance method. Add a self receiver to the declaration.".into());
        }
        match (sig.returns_value, function.returns_value()) {
            (true, false) => return Err("UFunction returns void. Remove the declared return type.".into()),
            (false, true) => return Err("UFunction returns a value. Declare its native return type.".into()),
            _ => {}
        }
        if !sig.arity.contains(&usize::from(arguments)) {
            return Err(format!(
                "Declaration has {} arguments; UFunction has {arguments}. Correct the native parameter list.",
                sig.arity.end()
            ));
        }
        match (sig.rpc_validation, function.network) {
            (Some(_), NetworkRole::Local) => Err("Native instance method, not a network RPC. Remove #[rpc].".into()),
            (Some(_), NetworkRole::InvalidDirection) => Err("Expected exactly one RPC direction. Use #[runtime_bindings] and #[bind_resolved_func] with a resolver for this function.".into()),
            (Some(false), NetworkRole::Rpc { with_validation: true }) => Err("RPC requires #[rpc(with_validation = true)].".into()),
            (Some(true), NetworkRole::Rpc { with_validation: false }) => Err("RPC has no validator. Use #[rpc].".into()),
            (None, _) | (Some(_), NetworkRole::Rpc { .. }) => Ok(arguments),
        }
    }
    pub const fn new(owner: &'static str, member: &'static str) -> Self {
        Self::for_target(owner, member, BindingTarget::Native)
    }

    const fn for_target(owner: &'static str, member: &'static str, target: BindingTarget) -> Self {
        Self {
            marker: std::marker::PhantomData,
            owner,
            member,
            target,
            signature: None,
            address: OnceLock::new(),
            lock: Mutex::new(()),
        }
    }
    /// Resolve the instance method's direct call or verified primary-vtable dispatch.
    pub const fn instance(owner: &'static str, member: &'static str) -> Self {
        Self::for_target(owner, member, BindingTarget::Instance)
    }
    /// # Safety
    /// The declaration must match the native ABI of the reflected context-object method.
    pub const unsafe fn discover_virtual(owner: &'static str, member: &'static str) -> Self {
        Self::for_target(owner, member, BindingTarget::Discover(VirtualMethod::Implementation))
    }
    /// # Safety
    /// The native ABI must match the validator of this RPC.
    pub const unsafe fn rpc_validator(owner: &'static str, member: &'static str, arity: usize) -> Self {
        Self::for_target(owner, member, BindingTarget::Discover(VirtualMethod::Validator)).with_rpc(arity, true)
    }
    pub const fn with_signature(mut self, is_static: bool, arity: RangeInclusive<usize>, returns_value: bool) -> Self {
        assert!(self.signature.is_none(), "binding signature already specified");
        self.signature = Some(MethodSignature {
            is_static,
            arity,
            returns_value,
            rpc_validation: None,
        });
        self
    }
    pub const fn with_rpc(mut self, arity: usize, with_validation: bool) -> Self {
        assert!(self.signature.is_none(), "binding signature already specified");
        self.signature = Some(MethodSignature {
            is_static: false,
            arity: arity..=arity,
            returns_value: false,
            rpc_validation: Some(with_validation),
        });
        self
    }
    /// # Safety
    /// The declared native ABI must match this RPC sender.
    pub const unsafe fn rpc_sender(
        owner: &'static str,
        member: &'static str,
        arity: usize,
        has_validator: bool,
    ) -> Self {
        Self::for_target(owner, member, BindingTarget::Sender).with_rpc(arity, has_validator)
    }
    pub const fn exec(owner: &'static str, member: &'static str) -> Self {
        Self::for_target(owner, member, BindingTarget::Exec)
    }
}

impl<S: unchained_macros_core::Selector> unchained_macros_core::AddressResolver for KismetReflectionResolver<S> {
    type Selector = S;
    type Context = KismetContext;

    unsafe fn resolve(&self, context: &KismetContext) -> Result<NonZeroUsize, String> {
        let _guard = self.lock.lock().map_err(|_| "Kismet resolver lock poisoned")?;

        if let Some(address) = self.address.get() {
            return Ok(*address);
        }

        let function = unsafe { context.prepare(self)? };
        let thunk = function.metadata.exec_thunk;
        let target = match self.target {
            BindingTarget::Exec => thunk.0,
            BindingTarget::Sender => unsafe { context.find_rpc_sender_address(self.member)? },
            BindingTarget::Native => unsafe { function.body(context.environment)? }.direct()?,
            BindingTarget::Instance => unsafe { context.instance_address(self.owner, function)? },
            BindingTarget::Discover(method) => {
                let slots = context.receiver(thunk, None)?.slots;
                let has_validator = self.signature.as_ref().and_then(|sig| sig.rpc_validation) == Some(true);
                unsafe { context.virtual_method_address(self.owner, slots, method, has_validator)? }
            }
        };
        if !matches!(self.target, BindingTarget::Exec) {
            unchained_log4rs::sinfo!(
                "Reflected {}::{}: thunk {:#x}, native {:#x}",
                self.owner,
                self.member,
                thunk.0,
                target
            );
        }
        let address = NonZeroUsize::new(target).ok_or("Null reflected target")?;

        self.address
            .set(address)
            .map_err(|_| "Kismet resolver was already published")?;

        Ok(address)
    }
}

mod exec_thunk;

pub use exec_thunk::{ExecEnvironment, ExecThunkParameters};

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use unchained_macros_core::AddressResolver;

    type Resolver = KismetReflectionResolver<()>;
    const CLASS: &str = "/Script/Fixture.Native";

    fn function(num_parms: u8, return_value_offset: u16) -> FunctionMetadata {
        FunctionMetadata {
            is_native: true,
            is_static: true,
            network: crate::NetworkRole::Local,
            exec_thunk: LiveThunkAddress(1),
            num_parms,
            return_value_offset,
        }
    }

    #[test_case::test_case(0, u16::MAX, 0; "no parameters")]
    #[test_case::test_case(1, 0, 0; "return only")]
    #[test_case::test_case(3, 16, 2; "two arguments and return")]
    #[test_case::test_case(2, u16::MAX, 2; "two arguments without return")]
    fn return_storage_is_not_an_argument(num_parms: u8, return_offset: u16, arguments: u8) {
        assert_eq!(function(num_parms, return_offset).arguments().unwrap(), arguments);
    }

    #[test_case::test_case(FunctionMetadata { is_native: false, ..function(1, 0) }, "not native"; "non-native function")]
    #[test_case::test_case(FunctionMetadata { exec_thunk: LiveThunkAddress(0), ..function(1, 0) }, "null"; "missing exec thunk")]
    #[test_case::test_case(function(0, 0), "parameter count"; "return without a parameter")]
    fn invalid_function_metadata_is_rejected(info: FunctionMetadata, diagnostic: &str) {
        assert!(info.arguments().unwrap_err().contains(diagnostic));
    }

    #[test_case::test_case(false, 0, false, "Remove the self parameter"; "receiver mismatch")]
    #[test_case::test_case(true, 0, true, "Remove the declared return type"; "return mismatch")]
    #[test_case::test_case(true, 1, false, "Correct the native parameter list"; "argument count mismatch")]
    fn ordinary_signature_reports_the_correction(is_static: bool, arity: usize, returns_value: bool, fix: &str) {
        let binding = Resolver::new(CLASS, "Call").with_signature(is_static, arity..=arity, returns_value);
        assert!(binding.validate(&function(0, u16::MAX)).unwrap_err().contains(fix));
    }

    #[test_case::test_case(Resolver::instance(CLASS, "Call"); "automatic dispatch")]
    #[test_case::test_case(unsafe { Resolver::discover_virtual(CLASS, "Call") }; "virtual dispatch")]
    fn static_signature_cannot_override_instance_dispatch(binding: Resolver) {
        let binding = binding.with_signature(true, 0..=0, false);
        assert!(binding
            .validate(&function(0, u16::MAX))
            .unwrap_err()
            .contains("Static native method"));
    }

    // Each reflection lookup consumes one response; unexpected lookups fail the test.
    fn reflection_context(responses: Vec<Result<FunctionMetadata, String>>) -> KismetContext {
        struct Fixture(RefCell<std::vec::IntoIter<Result<FunctionMetadata, String>>>);
        unsafe impl Reflection for Fixture {
            unsafe fn find_function(&self, owner: &str, member: &str) -> Result<FunctionMetadata, String> {
                assert_eq!((owner, member), (CLASS, "Call"));
                self.0.borrow_mut().next().expect("unexpected reflection lookup")
            }
        }
        unsafe {
            KismetContext::new(
                Fixture(RefCell::new(responses.into_iter())),
                ExecEnvironment {
                    module_base: 0,
                    frame_step: 0,
                    frame_step_explicit: 0,
                    frame_code_offset: 0,
                },
            )
        }
    }

    #[test_case::test_case(Resolver::exec(CLASS, "Call").with_rpc(3, true); "exec")]
    #[test_case::test_case(unsafe { Resolver::rpc_sender(CLASS, "Call", 3, true) }; "sender")]
    #[test_case::test_case(unsafe { Resolver::discover_virtual(CLASS, "Call") }.with_rpc(3, true); "implementation")]
    #[test_case::test_case(unsafe { Resolver::rpc_validator(CLASS, "Call", 3) }; "validator")]
    fn rpc_metadata_is_checked_before_resolving_any_target(binding: Resolver) {
        let metadata = FunctionMetadata {
            network: NetworkRole::Rpc { with_validation: true },
            is_static: false,
            ..function(2, u16::MAX)
        };
        let context = reflection_context(vec![Ok(metadata)]);
        assert!(unsafe { binding.resolve(&context) }
            .unwrap_err()
            .contains("3 arguments"));
    }

    #[test]
    fn failed_lookup_and_metadata_validation_remain_retryable() {
        unsafe extern "system" fn fixture_exec(
            _: *mut std::ffi::c_void,
            _: *mut std::ffi::c_void,
            _: *mut std::ffi::c_void,
        ) {
        }
        let entry = fixture_exec as *const () as usize;
        let context = reflection_context(vec![
            Err("class not loaded".into()),
            Ok(FunctionMetadata {
                exec_thunk: LiveThunkAddress(0),
                ..function(1, 0)
            }),
            Ok(FunctionMetadata {
                exec_thunk: LiveThunkAddress(entry),
                ..function(1, 0)
            }),
        ]);
        let resolver = Resolver::exec(CLASS, "Call");
        for expected in ["class not loaded", "null"] {
            assert!(unsafe { resolver.resolve(&context) }.unwrap_err().contains(expected));
        }
        assert_eq!(unsafe { resolver.resolve(&context) }.unwrap().get(), entry);
        assert_eq!(unsafe { resolver.resolve(&context) }.unwrap().get(), entry);
    }

    #[test_case::test_case(0, 2, 3; "module base")]
    #[test_case::test_case(1, 0, 3; "frame step")]
    #[test_case::test_case(1, 2, 0; "explicit frame step")]
    fn null_environment_addresses_fail_before_native_access(
        module_base: usize,
        frame_step: usize,
        frame_step_explicit: usize,
    ) {
        let environment = ExecEnvironment {
            module_base,
            frame_step,
            frame_step_explicit,
            frame_code_offset: 0,
        };
        assert!(unsafe { environment.resolve_body_call(function(0, u16::MAX), 0) }
            .unwrap_err()
            .contains("null address"));
    }
}
