#![doc = include_str!("../README.md")]

pub use unchained_macros_kismet_impl::kismet_runtime_bindings;

mod exec_binding;
pub mod observation;
pub mod rpc;
pub mod schema;

pub use exec_binding::{DummyExecTarget, KismetExecResolver};
use std::{
    collections::HashMap,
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
    pub exec_thunk: usize,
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

    /// Read a verified primary-vtable slot from the reflected class default object.
    /// # Safety
    /// `slot` must be an aligned, in-bounds byte offset for this concrete class.
    unsafe fn default_object_slot(&self, _owner: &str, _slot: usize) -> Result<usize, String> {
        Err("No default object receiver adapter".into())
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

/// Verified executable addresses and the host's FFrame layout.
#[derive(Clone, Copy, Debug)]
pub struct ExecEnvironment {
    pub module_base: usize,
    /// Native entries, never binding wrappers or detour trampolines.
    pub frame_step: usize,
    pub frame_step_explicit: usize,
    pub frame_code_offset: usize,
}

/// Game-thread reflection adapter and executable environment.
pub struct KismetContext {
    prepared_functions: HashMap<(&'static str, &'static str), FunctionMetadata>,
    receiver_slots: HashMap<usize, Result<rpc::RpcSlots, String>>,
    image: std::cell::OnceCell<Result<patternsleuth::image::Image<'static>, String>>,
    reflection: Box<dyn Reflection>,
    dummy_dispatch: Option<DummyDispatch>,
    environment: ExecEnvironment,
    observation_thread: u32,
    _game_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl KismetContext {
    /// # Safety
    /// Construct and use on the game thread once reflection is ready.
    /// Native callers must remain quiescent until bindings and hooks are published.
    /// The environment must describe the adapter's module and verified frame-step entries.
    pub unsafe fn new(reflection: impl Reflection + 'static, environment: ExecEnvironment) -> Self {
        Self {
            reflection: Box::new(reflection),
            prepared_functions: HashMap::new(),
            image: Default::default(),
            receiver_slots: Default::default(),
            dummy_dispatch: None,
            environment,
            observation_thread: exec_binding::current_thread_id(),
            _game_thread: std::marker::PhantomData,
        }
    }

    fn game_image(&self) -> Result<&patternsleuth::image::Image<'static>, String> {
        self.image
            .get_or_init(|| {
                patternsleuth::process::internal::read_image()
                    .map_err(|error| format!("Could not read the game image: {error}"))
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Discover virtual slots together before publishing the selected reflected bindings.
    /// # Safety
    /// Run on the game thread with native callers quiescent, after reflection is ready.
    pub unsafe fn initialize_reflected_bindings<S: unchained_macros_core::Selector>(
        &mut self,
        selector: S,
    ) -> Result<(), String> {
        use unchained_macros_core::{initialize_selected_bindings, selected_bindings_for};
        let bindings: Vec<_> = selected_bindings_for::<KismetReflectionResolver<S>>(selector).collect();
        let mut functions = HashMap::new();
        let mut thunks = std::collections::BTreeMap::new();
        for binding in &bindings {
            let resolver = &binding.resolver.implementation;
            if resolver.address.get().is_some() || !matches!(resolver.target, BindingTarget::Discover(_)) {
                continue;
            }
            let std::collections::hash_map::Entry::Vacant(function) =
                functions.entry((resolver.owner, resolver.member))
            else {
                continue;
            };
            let (metadata, _) = unsafe { resolver.metadata(self) }.map_err(|e| format!("{}: {e}", binding.name()))?;
            function.insert(metadata);
            if let std::collections::btree_map::Entry::Vacant(entry) = thunks.entry(metadata.exec_thunk) {
                let address = unsafe { exec_thunk::image_address(self, metadata.exec_thunk) }
                    .map_err(|e| format!("{}: {e}", binding.name()))?;
                entry.insert(address);
            }
        }
        if !thunks.is_empty() {
            self.receiver_slots =
                patternsleuth::resolvers::eval(self.game_image()?, |ctx| Box::pin(rpc::resolve_thunks(ctx, thunks)));
        }
        self.prepared_functions = functions;
        let result = unsafe { initialize_selected_bindings(self, bindings) };
        self.prepared_functions.clear();
        result
    }

    /// Supply a game-thread frame adapter for verified void dummy exec entries.
    /// # Safety
    /// On false the adapter must leave the frame unchanged. On true it must
    /// consume and finish it exactly once and release all owned argument slots.
    pub unsafe fn with_dummy_dispatch(mut self, dispatch: DummyDispatch) -> Self {
        self.dummy_dispatch = Some(dispatch);
        self
    }
}

impl FunctionMetadata {
    fn arguments(&self) -> Result<u8, String> {
        if !self.is_native {
            return Err("Reflected function is not native. Remove its native binding; use ProcessEvent to invoke its UFunction.".into());
        }

        if self.exec_thunk == 0 {
            return Err("Reflected exec thunk is null".into());
        }

        self.num_parms
            .checked_sub(u8::from(self.return_value_offset != u16::MAX))
            .ok_or_else(|| "Invalid reflected parameter count".into())
    }
}

unsafe fn decode_native(thunk: usize, arguments: u8, environment: ExecEnvironment) -> Result<usize, String> {
    if environment.module_base == 0 || environment.frame_step == 0 || environment.frame_step_explicit == 0 {
        return Err("Kismet executable environment contains a null address".into());
    }

    let parameters = if arguments == 0 {
        ExecThunkParameters::NoArguments {
            frame_code_offset: environment.frame_code_offset,
        }
    } else {
        ExecThunkParameters::Stepped
    };

    unsafe {
        native_body(
            thunk,
            environment.module_base,
            environment.frame_step,
            environment.frame_step_explicit,
            parameters,
        )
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
    Exec,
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
        let function = match context.prepared_functions.get(&(self.owner, self.member)) {
            Some(&function) => function,
            None => unsafe { context.reflection.find_function(self.owner, self.member)? },
        };
        let arguments = self
            .validate(&function)
            .map_err(|error| format!("{}::{}: {error}", self.owner, self.member))?;
        Ok((function, arguments))
    }

    fn validate(&self, function: &FunctionMetadata) -> Result<u8, String> {
        let arguments = function.arguments()?;
        if function.is_static
            && matches!(
                self.target,
                BindingTarget::Discover(VirtualMethod::Implementation) | BindingTarget::Explicit(_)
            )
            && self.rpc_validation.is_none()
        {
            return Err(
                "Static native method. Remove #[kismet_virtual] and declare it without a self parameter.".into(),
            );
        }
        if let Some(expected) = self.rpc_validation {
            if function.is_static {
                return Err("Static native method. Remove #[kismet_rpc] and the self parameter.".into());
            }
            let with_validation = match function.network {
                NetworkRole::Local => return Err("Native instance method, not a network RPC. Remove #[kismet_rpc].".into()),
                NetworkRole::InvalidDirection => return Err("Expected exactly one RPC direction. Use #[runtime_bindings] and #[bind_resolved_func] with a resolver for this function.".into()),
                NetworkRole::Rpc { with_validation } => with_validation,
            };
            if expected != with_validation {
                let attribute = if with_validation {
                    "#[kismet_rpc(with_validation = true)]"
                } else {
                    "#[kismet_rpc]"
                };
                return Err(format!(
                    "RPC declaration disagrees with FUNC_NetValidate. Use {attribute}."
                ));
            }
        }
        if let Some(sig) = &self.signature {
            if sig.is_static != function.is_static {
                return Err(if function.is_static {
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
            // A returning native binding may explicitly declare the ABI's hidden return buffer.
            let reflected = usize::from(arguments);
            if !sig.arity.contains(&reflected) {
                return Err(format!(
                    "Declaration has {} arguments; UFunction has {reflected}. Correct the native parameter list.",
                    sig.arity.end()
                ));
            }
        }
        Ok(arguments)
    }
    pub const fn new(owner: &'static str, member: &'static str) -> Self {
        Self {
            marker: std::marker::PhantomData,
            owner,
            member,
            target: BindingTarget::Native,
            signature: None,
            rpc_validation: None,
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
    /// The native ABI must match the selected method of this validated RPC.
    pub const unsafe fn validated_rpc(owner: &'static str, member: &'static str, validator: bool) -> Self {
        let mut resolver = Self::new(owner, member);
        resolver.rpc_validation = Some(true);
        resolver.target = BindingTarget::Discover(if validator {
            VirtualMethod::Validator
        } else {
            VirtualMethod::Implementation
        });
        resolver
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
            BindingTarget::Exec => thunk,
            BindingTarget::Native => unsafe { decode_native(thunk, arguments, context.environment)? },
            BindingTarget::Explicit(slot) => {
                let target = unsafe { context.reflection.default_object_slot(self.owner, slot)? };
                unsafe { exec_thunk::verify_virtual(thunk, target, slot, context.environment)? };
                target
            }
            BindingTarget::Discover(method) => unsafe {
                exec_thunk::virtual_target(context, self.owner, thunk, method, self.rpc_validation == Some(true))?
            },
        };
        if !matches!(self.target, BindingTarget::Exec) {
            unchained_log4rs::sinfo!(
                "Reflected {}::{}: thunk {:#x}, native {:#x}",
                self.owner,
                self.member,
                thunk,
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

pub use exec_thunk::{native_body, ExecThunkParameters};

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
            exec_thunk: 1,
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

    #[test]
    fn invalid_function_metadata_is_rejected() {
        let mut info = function(1, 0);

        info.is_native = false;

        assert!(info.arguments().unwrap_err().contains("not native"));

        info.is_native = true;

        info.exec_thunk = 0;

        assert!(info.arguments().unwrap_err().contains("null"));

        info.exec_thunk = 1;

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
            Resolver::exec(class, "Call"),
            unsafe { Resolver::validated_rpc(class, "Call", false) },
            unsafe { Resolver::validated_rpc(class, "Call", true) },
        ] {
            let binding = binding.with_rpc(3, true);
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
                exec_thunk: 0,
                ..function(1, 0)
            })
        }
    }

    #[test]
    fn failed_lookup_and_metadata_validation_remain_retryable() {
        let reads = Rc::new(Cell::new(0));

        let ready = Rc::new(Cell::new(false));

        // An unusable environment ensures metadata errors never reach native decoding.
        let context = KismetContext {
            prepared_functions: HashMap::new(),
            image: Default::default(),
            receiver_slots: Default::default(),
            dummy_dispatch: None,
            reflection: Box::new(MetadataReflection {
                reads: reads.clone(),
                ready: ready.clone(),
            }),

            environment: ExecEnvironment {
                module_base: 0,
                frame_step: 0,
                frame_step_explicit: 0,
                frame_code_offset: 0,
            },

            observation_thread: exec_binding::current_thread_id(),
            _game_thread: std::marker::PhantomData,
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
            assert!(unsafe { decode_native(1, 0, environment) }
                .unwrap_err()
                .contains("null address"));
        }
    }
}
