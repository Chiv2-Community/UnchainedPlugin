use crate::{
    exec_binding,
    rpc::{self, ImageThunkAddress, LiveThunkAddress, RpcSlots},
    BindingTarget, DummyDispatch, ExecEnvironment, FunctionMetadata, KismetReflectionResolver, Reflection,
    VirtualMethod,
};
use std::collections::HashMap;

/// Game-thread reflection adapter and executable environment.
pub struct KismetContext {
    prepared_functions: HashMap<(&'static str, &'static str), FunctionMetadata>,
    receiver_slots: HashMap<LiveThunkAddress, Result<RpcSlots, String>>,
    pub(super) reflection: Box<dyn Reflection>,
    pub(super) dummy_dispatch: Option<DummyDispatch>,
    pub(super) environment: ExecEnvironment,
    pub(super) observation_thread: u32,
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
            receiver_slots: Default::default(),
            dummy_dispatch: None,
            environment,
            observation_thread: exec_binding::current_thread_id(),
            _game_thread: std::marker::PhantomData,
        }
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
        let mut image = None;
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
            let thunk = LiveThunkAddress(metadata.exec_thunk);
            if let std::collections::btree_map::Entry::Vacant(entry) = thunks.entry(thunk) {
                let image = match &mut image {
                    Some(image) => image,
                    None => image.insert(
                        patternsleuth::process::internal::read_image()
                            .map_err(|e| format!("{}: could not read the game image: {e}", binding.name()))?,
                    ),
                };
                let address = unsafe { self.resolve_thunk_address(thunk, image.base_address) }
                    .map_err(|e| format!("{}: {e}", binding.name()))?;
                entry.insert(address);
            }
        }
        if let Some(image) = image {
            self.receiver_slots =
                patternsleuth::resolvers::eval(&image, |ctx| Box::pin(rpc::resolve_thunks(ctx, thunks)));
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

    pub(super) unsafe fn find_function(
        &self,
        owner: &'static str,
        member: &'static str,
    ) -> Result<FunctionMetadata, String> {
        match self.prepared_functions.get(&(owner, member)) {
            Some(&function) => Ok(function),
            None => unsafe { self.reflection.find_function(owner, member) },
        }
    }

    /// Translate a live exec thunk entry to the corresponding address in the scan image.
    unsafe fn resolve_thunk_address(
        &self,
        LiveThunkAddress(thunk): LiveThunkAddress,
        image_base: u64,
    ) -> Result<ImageThunkAddress, String> {
        let base = self.environment.module_base;
        unsafe { self.environment.extent(thunk)? };
        thunk
            .checked_sub(base)
            .and_then(|rva| image_base.checked_add(rva as u64))
            .map(ImageThunkAddress)
            .ok_or_else(|| "Invalid reflected thunk address".into())
    }

    /// Read the native method address from the receiver slot discovered for this thunk.
    pub(super) unsafe fn resolve_virtual_method_thunk_address(
        &self,
        owner: &str,
        thunk: LiveThunkAddress,
        method: VirtualMethod,
        with_validation: bool,
    ) -> Result<usize, String> {
        let env = self.environment;
        let slots = self
            .receiver_slots
            .get(&thunk)
            .ok_or_else(|| {
                format!(
                    "No prepared virtual slots for {owner} at {:#x}; call initialize_reflected_bindings first",
                    thunk.0
                )
            })?
            .as_ref()
            .map_err(Clone::clone)?;
        let slot = match *slots {
            RpcSlots::RpcVTableOffset(offset) if !with_validation && method == VirtualMethod::Implementation => offset,
            RpcSlots::RpcVTableOffset(_) => return Err("Expected two primary receiver callsites, found one".into()),
            RpcSlots::ValidatedRpcVTableOffsets {
                validator,
                implementation,
            } if with_validation => match method {
                VirtualMethod::Implementation => implementation,
                VirtualMethod::Validator => validator,
            },
            RpcSlots::ValidatedRpcVTableOffsets { .. } => {
                return Err("Expected one primary receiver callsite, found two. For a validated RPC, use #[kismet_rpc(with_validation = true)].".into());
            }
        };
        let target = unsafe { self.reflection.default_object_slot(owner, slot)? };
        match unsafe { env.extent(target) } {
            Ok(body) => return Ok(body.start),
            Err(error) if method != VirtualMethod::Validator => return Err(error),
            Err(_) => (),
        }
        // A validator may be a leaf stub consisting of a direct jump to the real body.
        let end = target.checked_add(5).ok_or("Invalid validator stub address")?;
        if !unsafe { env.executable_range(target, end) } {
            return Err("Invalid validated RPC target".into());
        }
        let stub = unsafe { std::slice::from_raw_parts(target as *const u8, 5) };
        if stub[0] != 0xe9 {
            return Err("Unsupported validator leaf stub".into());
        }
        let offset = i32::from_le_bytes(stub[1..].try_into().unwrap());
        let body = end
            .checked_add_signed(offset as isize)
            .ok_or("Invalid validator jump")?;
        Ok(unsafe { env.extent(body)? }.start)
    }
}
