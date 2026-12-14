#![doc = include_str!("../README.md")]

pub use unchained_macros_kismet_impl::kismet_runtime_bindings;

mod context;
mod exec_binding;
pub mod observation;
pub mod rpc;
pub mod schema;

pub use context::KismetContext;
pub use exec_binding::{DummyExecTarget, KismetExecResolver};
pub use rpc::LiveThunkAddress;
use std::{
    num::NonZeroUsize,
    sync::{Mutex, OnceLock},
};

pub type DummyDispatch =
    unsafe fn(*mut std::ffi::c_void, &[schema::Parameter], &[usize], observation::EntryCallback) -> bool;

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
    fn arguments(&self) -> Result<u8, String> {
        if !self.is_native {
            return Err("Reflected function is not native. Remove its native binding; use ProcessEvent to invoke its UFunction.".into());
        }

        self.exec_thunk.nonzero()?;

        self.num_parms
            .checked_sub(u8::from(self.return_value_offset != u16::MAX))
            .ok_or_else(|| "Invalid reflected parameter count".into())
    }
}

pub struct KismetReflectionResolver<S = ()> {
    marker: std::marker::PhantomData<S>,
    pub owner: &'static str,
    pub member: &'static str,
    target: BindingTarget,
    signature: Option<MethodSignature>,
    rpc_validation: Option<bool>,
    address: OnceLock<NonZeroUsize>,
    lock: Mutex<()>,
}

struct MethodSignature {
    is_static: bool,
    arity: std::ops::RangeInclusive<usize>,
    returns_value: bool,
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
        let Some(sig) = &self.signature else {
            if function.is_static && matches!(self.target, BindingTarget::Instance | BindingTarget::Discover(_)) {
                return Err("Static native method. Declare it without a self parameter.".into());
            }
            return Ok(arguments);
        };

        if sig.is_static != function.is_static {
            return Err(if self.rpc_validation.is_some() {
                "Static native method. Remove #[rpc] and the self parameter."
            } else if function.is_static {
                "Static native method. Remove the self parameter."
            } else {
                "Instance method. Add a self receiver to the declaration."
            }
            .into());
        }
        let returns_value = function.return_value_offset != u16::MAX;
        if sig.returns_value != returns_value {
            return Err(if returns_value {
                "UFunction returns a value. Declare its native return type."
            } else {
                "UFunction returns void. Remove the declared return type."
            }
            .into());
        }
        if !sig.arity.contains(&usize::from(arguments)) {
            return Err(format!(
                "Declaration has {} arguments; UFunction has {arguments}. Correct the native parameter list.",
                sig.arity.end()
            ));
        }
        let Some(expected_validation) = self.rpc_validation else {
            return Ok(arguments);
        };
        let with_validation = match function.network {
            NetworkRole::Local => return Err("Native instance method, not a network RPC. Remove #[rpc].".into()),
            NetworkRole::InvalidDirection => return Err("Expected exactly one RPC direction. Use #[runtime_bindings] and #[bind_resolved_func] with a resolver for this function.".into()),
            NetworkRole::Rpc { with_validation } => with_validation,
        };
        if expected_validation != with_validation {
            let attribute = if with_validation {
                "#[rpc(with_validation = true)]"
            } else {
                "#[rpc]"
            };
            return Err(format!(
                "RPC declaration disagrees with FUNC_NetValidate. Use {attribute}."
            ));
        }
        Ok(arguments)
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
            rpc_validation: None,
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
    pub const fn with_signature(
        mut self,
        is_static: bool,
        arity: std::ops::RangeInclusive<usize>,
        returns_value: bool,
    ) -> Self {
        self.signature = Some(MethodSignature {
            is_static,
            arity,
            returns_value,
        });
        self
    }
    pub const fn with_rpc(mut self, arity: usize, with_validation: bool) -> Self {
        self.rpc_validation = Some(with_validation);
        self.with_signature(false, arity..=arity, false)
    }
    /// # Safety
    /// The declared native ABI must match this RPC sender.
    pub const unsafe fn rpc_sender(owner: &'static str, member: &'static str, arity: usize, validated: bool) -> Self {
        Self::for_target(owner, member, BindingTarget::Sender).with_rpc(arity, validated)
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
                let slots = context.receiver(thunk)?.slots;
                let validated = self.rpc_validation == Some(true);
                unsafe { context.virtual_method_address(self.owner, slots, method, validated)? }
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
        let binding = KismetReflectionResolver::<()>::new("Class", "Call").with_signature(
            is_static,
            arity..=arity,
            returns_value,
        );
        assert!(binding.validate(&function(0, u16::MAX)).unwrap_err().contains(fix));
    }

    // Each reflection lookup consumes one response; unexpected lookups fail the test.
    fn reflection_context(responses: Vec<Result<FunctionMetadata, String>>) -> KismetContext {
        struct Fixture(RefCell<std::vec::IntoIter<Result<FunctionMetadata, String>>>);
        unsafe impl Reflection for Fixture {
            unsafe fn find_function(&self, owner: &str, member: &str) -> Result<FunctionMetadata, String> {
                assert_eq!((owner, member), ("/Script/Fixture.Native", "Call"));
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

    #[test]
    fn rpc_metadata_is_checked_before_resolving_any_target() {
        let metadata = FunctionMetadata {
            network: NetworkRole::Rpc { with_validation: true },
            is_static: false,
            ..function(2, u16::MAX)
        };
        type Resolver = KismetReflectionResolver<()>;
        let class = "/Script/Fixture.Native";
        for binding in [
            Resolver::exec(class, "Call").with_rpc(3, true),
            unsafe { Resolver::rpc_sender(class, "Call", 3, true) },
            unsafe { Resolver::discover_virtual(class, "Call") }.with_rpc(3, true),
            unsafe { Resolver::rpc_validator(class, "Call", 3) },
        ] {
            let context = reflection_context(vec![Ok(metadata)]);
            assert!(unsafe { binding.resolve(&context) }
                .unwrap_err()
                .contains("3 arguments"));
        }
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
        let resolver = KismetReflectionResolver::<()>::exec("/Script/Fixture.Native", "Call");
        for expected in ["class not loaded", "null"] {
            assert!(unsafe { resolver.resolve(&context) }.unwrap_err().contains(expected));
        }
        assert_eq!(unsafe { resolver.resolve(&context) }.unwrap().get(), entry);
        assert_eq!(unsafe { resolver.resolve(&context) }.unwrap().get(), entry);
    }

    #[test]
    fn null_environment_addresses_fail_before_native_access() {
        let environment = ExecEnvironment {
            module_base: 1,
            frame_step: 2,
            frame_step_explicit: 3,
            frame_code_offset: 0,
        };

        for environment in [
            ExecEnvironment {
                module_base: 0,
                ..environment
            },
            ExecEnvironment {
                frame_step: 0,
                ..environment
            },
            ExecEnvironment {
                frame_step_explicit: 0,
                ..environment
            },
        ] {
            assert!(unsafe { environment.resolve_body_call(LiveThunkAddress(1), 0) }
                .unwrap_err()
                .contains("null address"));
        }
    }
}
