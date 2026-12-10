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
    ) -> Result<std::collections::HashMap<&'static str, Result<u64, String>>, String> {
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
    rpc: Option<(usize, bool)>,
    address: OnceLock<NonZeroUsize>,
    lock: Mutex<()>,
}

#[derive(Clone, Copy)]
enum BindingTarget {
    Native,
    Exec,
    Sender,
    Explicit(usize),
    Discover(VirtualMethod),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VirtualMethod {
    Implementation,
    Validator,
}

impl<S> KismetReflectionResolver<S> {
    unsafe fn metadata(&self, context: &KismetContext) -> Result<(FunctionMetadata, u8), String> {
        let function = unsafe { context.find_function(self.owner, self.member)? };
        let arguments = self
            .validate(&function)
            .map_err(|error| format!("{}::{}: {error}", self.owner, self.member))?;
        Ok((function, arguments))
    }

    fn validate(&self, function: &FunctionMetadata) -> Result<u8, String> {
        let arguments = function.arguments()?;
        if let Some((arity, expected_validation)) = self.rpc {
            if function.is_static {
                return Err("Static native method. Remove #[kismet_rpc] and the self parameter.".into());
            }
            let with_validation = match function.network {
                NetworkRole::Local => return Err("Native instance method, not a network RPC. Remove #[kismet_rpc].".into()),
                NetworkRole::InvalidDirection => return Err("Expected exactly one RPC direction. Use #[runtime_bindings] and #[bind_resolved_func] with a resolver for this function.".into()),
                NetworkRole::Rpc { with_validation } => with_validation,
            };
            if expected_validation != with_validation {
                let attribute = if with_validation {
                    "#[kismet_rpc(with_validation = true)]"
                } else {
                    "#[kismet_rpc]"
                };
                return Err(format!(
                    "RPC declaration disagrees with FUNC_NetValidate. Use {attribute}."
                ));
            }
            if function.return_value_offset != u16::MAX {
                return Err("Expected a void RPC; UFunction returns a value.".into());
            }
            if arity != usize::from(arguments) {
                return Err(format!(
                    "Declaration has {arity} arguments; UFunction has {arguments}. Correct the native parameter list."
                ));
            }
        } else if function.is_static
            && matches!(
                self.target,
                BindingTarget::Discover(VirtualMethod::Implementation) | BindingTarget::Explicit(_)
            )
        {
            return Err(
                "Static native method. Remove #[kismet_virtual] and declare it without a self parameter.".into(),
            );
        }
        Ok(arguments)
    }
    pub const fn new(owner: &'static str, member: &'static str) -> Self {
        Self {
            marker: std::marker::PhantomData,
            owner,
            member,
            target: BindingTarget::Native,
            rpc: None,
            address: OnceLock::new(),
            lock: Mutex::new(()),
        }
    }
    /// # Safety
    /// The reflected thunk must dispatch on its context object's primary vtable
    /// at this verified byte offset, with the declared native ABI.
    pub const unsafe fn virtual_slot(owner: &'static str, member: &'static str, slot: usize) -> Self {
        let mut resolver = Self::new(owner, member);
        resolver.target = BindingTarget::Explicit(slot);
        resolver
    }
    /// # Safety
    /// The declaration must match the native ABI of the reflected context-object method.
    pub const unsafe fn discover_virtual(owner: &'static str, member: &'static str) -> Self {
        let mut resolver = Self::new(owner, member);
        resolver.target = BindingTarget::Discover(VirtualMethod::Implementation);
        resolver
    }
    /// # Safety
    /// The native ABI must match the validator of this RPC.
    pub const unsafe fn rpc_validator(owner: &'static str, member: &'static str, arity: usize) -> Self {
        let mut resolver = Self::new(owner, member).with_rpc(arity, true);
        resolver.target = BindingTarget::Discover(VirtualMethod::Validator);
        resolver
    }
    pub const fn with_rpc(mut self, arity: usize, with_validation: bool) -> Self {
        self.rpc = Some((arity, with_validation));
        self
    }
    /// # Safety
    /// The declared native ABI must match this RPC sender.
    pub const unsafe fn rpc_sender(owner: &'static str, member: &'static str, arity: usize, validated: bool) -> Self {
        let mut resolver = Self::new(owner, member).with_rpc(arity, validated);
        resolver.target = BindingTarget::Sender;
        resolver
    }
    pub const fn exec(owner: &'static str, member: &'static str) -> Self {
        let mut resolver = Self::new(owner, member);
        resolver.target = BindingTarget::Exec;
        resolver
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

        let (function, arguments) = unsafe { self.metadata(context)? };
        let thunk = function.exec_thunk;
        let target = match self.target {
            BindingTarget::Exec => thunk.0,
            BindingTarget::Sender => unsafe { context.sender_address(self.member)? },
            BindingTarget::Native => unsafe { context.environment.resolve_direct_call_target(thunk, arguments)? },
            BindingTarget::Explicit(slot) => {
                let target = unsafe { context.reflection.default_object_slot(self.owner, slot)? };
                unsafe { context.environment.verify_virtual(thunk, target, slot)? };
                target
            }
            BindingTarget::Discover(method) => unsafe {
                context.resolve_virtual_method_thunk_address(
                    self.owner,
                    thunk,
                    method,
                    matches!(self.rpc, Some((_, true))),
                )?
            },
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
    use std::{cell::Cell, rc::Rc};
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

    #[test]
    fn invalid_function_metadata_is_rejected() {
        let mut info = function(1, 0);

        info.is_native = false;

        assert!(info.arguments().unwrap_err().contains("not native"));

        info.is_native = true;

        info.exec_thunk = LiveThunkAddress(0);

        assert!(info.arguments().unwrap_err().contains("null"));

        info.exec_thunk = LiveThunkAddress(1);

        info.num_parms = 0;

        assert!(info.arguments().unwrap_err().contains("parameter count"));
    }

    #[test]
    fn rpc_metadata_is_checked_before_resolving_any_target() {
        struct WrongArity;
        unsafe impl Reflection for WrongArity {
            unsafe fn find_function(&self, _: &str, _: &str) -> Result<FunctionMetadata, String> {
                Ok(FunctionMetadata {
                    network: NetworkRole::Rpc { with_validation: true },
                    is_static: false,
                    ..function(2, u16::MAX)
                })
            }
        }
        let context = unsafe {
            KismetContext::new(
                WrongArity,
                ExecEnvironment {
                    module_base: 0,
                    frame_step: 0,
                    frame_step_explicit: 0,
                    frame_code_offset: 0,
                },
            )
        };
        type Resolver = KismetReflectionResolver<()>;
        let class = "/Script/Fixture.Native";
        for binding in [
            Resolver::exec(class, "Call").with_rpc(3, true),
            unsafe { Resolver::discover_virtual(class, "Call") }.with_rpc(3, true),
            unsafe { Resolver::rpc_validator(class, "Call", 3) },
        ] {
            assert!(unsafe { binding.resolve(&context) }
                .unwrap_err()
                .contains("3 arguments"));
        }
    }

    struct MetadataReflection {
        reads: Rc<Cell<usize>>,
        ready: Rc<Cell<bool>>,
    }

    // SAFETY: Only copied invalid metadata is returned; tests reject it before decoding.
    unsafe impl Reflection for MetadataReflection {
        unsafe fn find_function(&self, owner: &str, member: &str) -> Result<FunctionMetadata, String> {
            assert_eq!((owner, member), ("/Script/Fixture.Native", "Call"));

            self.reads.set(self.reads.get() + 1);

            if !self.ready.get() {
                return Err("class not loaded".into());
            }

            Ok(FunctionMetadata {
                exec_thunk: LiveThunkAddress(0),
                ..function(1, 0)
            })
        }
    }

    #[test]
    fn failed_lookup_and_metadata_validation_remain_retryable() {
        let reads = Rc::new(Cell::new(0));

        let ready = Rc::new(Cell::new(false));

        // An unusable environment ensures metadata errors never reach native decoding.
        let context = unsafe {
            KismetContext::new(
                MetadataReflection {
                    reads: reads.clone(),
                    ready: ready.clone(),
                },
                ExecEnvironment {
                    module_base: 0,
                    frame_step: 0,
                    frame_step_explicit: 0,
                    frame_code_offset: 0,
                },
            )
        };

        let resolver = KismetReflectionResolver::<()>::new("/Script/Fixture.Native", "Call");

        for expected in ["class not loaded", "class not loaded", "null", "null"] {
            if reads.get() == 2 {
                ready.set(true);
            }

            assert!(unsafe { resolver.resolve(&context) }.unwrap_err().contains(expected));

            assert!(resolver.address.get().is_none());
        }

        assert_eq!(reads.get(), 4);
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
            assert!(
                unsafe { environment.resolve_direct_call_target(LiveThunkAddress(1), 0) }
                    .unwrap_err()
                    .contains("null address")
            );
        }
    }
}
