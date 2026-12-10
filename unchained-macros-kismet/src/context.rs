use crate::{
    exec_binding,
    rpc::{self, ImageThunkAddress, LiveThunkAddress, RpcSlots},
    BindingTarget, DummyDispatch, ExecEnvironment, FunctionMetadata, KismetReflectionResolver, Reflection,
    VirtualMethod,
};
use std::collections::{hash_map, BTreeMap, HashMap};
use unchained_macros_core::{FunctionBinding, Selector};

/// Game-thread reflection adapter and executable environment.
pub struct KismetContext {
    prepared_functions: HashMap<(&'static str, &'static str), FunctionMetadata>,
    sender_offsets: HashMap<&'static str, Result<u64, String>>,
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
            sender_offsets: Default::default(),
            receiver_slots: Default::default(),
            dummy_dispatch: None,
            environment,
            observation_thread: exec_binding::current_thread_id(),
            _game_thread: std::marker::PhantomData,
        }
    }

    /// Discover virtual slots together before publishing the selected reflected bindings.
    /// Discovery requires the configured module to be the process executable.
    /// # Safety
    /// Run on the game thread with native callers quiescent, after reflection is ready.
    pub unsafe fn initialize_reflected_bindings<S: Selector>(&mut self, selector: S) -> Result<(), String> {
        use unchained_macros_core::{initialize_selected_bindings, selected_bindings_for};
        let bindings: Vec<_> = selected_bindings_for::<KismetReflectionResolver<S>>(selector).collect();
        unsafe { self.prepare_discovery(&bindings)? };
        let result = unsafe { initialize_selected_bindings(self, bindings) };
        self.prepared_functions.clear();
        result
    }

    unsafe fn prepare_discovery<S: Selector>(
        &mut self,
        bindings: &[&FunctionBinding<KismetReflectionResolver<S>>],
    ) -> Result<(), String> {
        let mut pending = bindings
            .iter()
            .copied()
            .filter(|binding| {
                let resolver = &binding.resolver.implementation;
                resolver.address.get().is_none()
                    && matches!(resolver.target, BindingTarget::Sender | BindingTarget::Discover(_))
            })
            .peekable();
        let Some(&first) = pending.peek() else { return Ok(()) };
        let mut functions = HashMap::new();
        let mut receiver_thunks = BTreeMap::new();
        let mut senders = BTreeMap::new();
        for binding in pending {
            let resolver = &binding.resolver.implementation;
            let metadata = match functions.entry((resolver.owner, resolver.member)) {
                hash_map::Entry::Occupied(entry) => *entry.get(),
                hash_map::Entry::Vacant(entry) => *entry.insert(
                    unsafe { resolver.metadata(self) }
                        .map_err(|e| binding.format_error(e))?
                        .0,
                ),
            };
            if matches!(resolver.target, BindingTarget::Sender) {
                if senders
                    .insert(resolver.member, resolver.owner)
                    .is_some_and(|owner| owner != resolver.owner)
                {
                    return Err(binding.format_error("RPC sender name is shared by multiple reflected classes"));
                }
            } else {
                receiver_thunks.entry(metadata.exec_thunk).or_insert(binding);
            }
        }
        let image = read_discovery_image(self.environment.module_base).map_err(|e| first.format_error(e))?;
        if !receiver_thunks.is_empty() {
            let thunks = receiver_thunks
                .into_iter()
                .map(|(thunk, binding)| {
                    let address = unsafe { self.resolve_thunk_address(thunk, image.base_address) }
                        .map_err(|e| binding.format_error(e))?;
                    Ok::<_, String>((thunk, address))
                })
                .collect::<Result<_, _>>()?;
            self.receiver_slots =
                patternsleuth::resolvers::eval(&image, |ctx| Box::pin(rpc::resolve_thunks(ctx, thunks)));
        }
        if !senders.is_empty() {
            self.sender_offsets = unsafe {
                self.reflection
                    .rpc_sender_offsets(&image, self.environment.module_base, &senders)
            }
            .unwrap_or_else(|error| senders.into_keys().map(|member| (member, Err(error.clone()))).collect());
        }
        self.prepared_functions = functions;
        Ok(())
    }

    pub(super) unsafe fn sender_address(&self, member: &str) -> Result<usize, String> {
        let offset = self
            .sender_offsets
            .get(member)
            .ok_or("RPC sender discovery was not prepared")?
            .as_ref()
            .map_err(Clone::clone)?;
        let offset = usize::try_from(*offset).map_err(|_| "Invalid RPC sender offset")?;
        let target = self
            .environment
            .module_base
            .checked_add(offset)
            .ok_or("Invalid RPC sender address")?;
        Ok(unsafe { self.environment.extent(target)? }.start)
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

    /// Read the native method address from the instance's vtable slot discovered for this thunk.
    pub(super) unsafe fn resolve_virtual_method_thunk_address(
        &self,
        owner: &str,
        thunk: LiveThunkAddress,
        method: VirtualMethod,
        with_validation: bool,
    ) -> Result<usize, String> {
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
            RpcSlots::RpcVTableOffset(_) => {
                return Err("Expected two calls through the instance's primary vtable, found one".into())
            }
            RpcSlots::ValidatedRpcVTableOffsets {
                validator,
                implementation,
            } if with_validation => match method {
                VirtualMethod::Implementation => implementation,
                VirtualMethod::Validator => validator,
            },
            RpcSlots::ValidatedRpcVTableOffsets { .. } => {
                return Err("Expected one call through the instance's primary vtable, found two. For a validated RPC, use #[kismet_rpc(with_validation = true)].".into());
            }
        };
        let target = unsafe { self.reflection.default_object_slot(owner, slot)? };
        unsafe { self.environment.verify_vtable_target(target)? };
        Ok(target)
    }
}

fn read_discovery_image(module_base: usize) -> Result<patternsleuth::image::Image<'static>, String> {
    // PatternSleuth reads the main executable and reports its preferred PE base.
    let executable = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }
        .map_err(|e| format!("could not find the main executable: {e}"))?;
    if module_base != executable.0 as usize {
        return Err("virtual slot discovery requires the main executable module".into());
    }
    patternsleuth::process::internal::read_image().map_err(|e| format!("could not read the game image: {e}"))
}

#[cfg(all(test, target_os = "windows", target_arch = "x86_64"))]
mod tests {
    use super::*;

    // This standalone vtable entry has no unwind record.
    core::arch::global_asm!(
        ".text",
        ".globl kismet_test_body, kismet_test_leaf",
        ".seh_proc kismet_test_body",
        "kismet_test_body:",
        ".seh_endprologue",
        "ret",
        ".seh_endproc",
        "kismet_test_leaf:",
        ".byte 0xe9",
        ".long kismet_test_body - . - 4",
    );
    unsafe extern "C" {
        fn kismet_test_body();
        fn kismet_test_leaf();
    }

    struct Slot(usize);
    unsafe impl Reflection for Slot {
        unsafe fn find_function(&self, _: &str, _: &str) -> Result<FunctionMetadata, String> {
            unreachable!()
        }
        unsafe fn default_object_slot(&self, _: &str, slot: usize) -> Result<usize, String> {
            assert!(matches!(slot, 8 | 16));
            Ok(self.0)
        }
    }

    #[test]
    fn discovery_rejects_a_loaded_dll() {
        let dll = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(windows::core::w!("kernel32.dll")) }
            .unwrap();
        assert_eq!(
            read_discovery_image(dll.0 as usize).err().as_deref(),
            Some("virtual slot discovery requires the main executable module")
        );
    }

    #[test]
    fn rpc_vtable_targets_require_executable_memory_but_not_unwind_records() {
        use windows::Win32::System::Diagnostics::Debug::RtlLookupFunctionEntry;
        let body = kismet_test_body as *const () as usize;
        let mut image = 0;
        assert!(!unsafe { RtlLookupFunctionEntry(body as u64, &mut image, None) }.is_null());
        let env = ExecEnvironment {
            module_base: image as usize,
            frame_step: 0,
            frame_step_explicit: 0,
            frame_code_offset: 0,
        };
        let thunk = LiveThunkAddress(body);
        let resolve = |target, method| {
            let mut context = unsafe { KismetContext::new(Slot(target), env) };
            context.receiver_slots.insert(
                thunk,
                Ok(RpcSlots::ValidatedRpcVTableOffsets {
                    validator: 8,
                    implementation: 16,
                }),
            );
            unsafe { context.resolve_virtual_method_thunk_address("Fixture", thunk, method, true) }
        };
        let leaf = kismet_test_leaf as *const () as usize;
        for method in [VirtualMethod::Validator, VirtualMethod::Implementation] {
            assert_eq!(resolve(body, method), Ok(body));
            assert_eq!(resolve(leaf, method), Ok(leaf));
            assert!(resolve(image as usize, method).is_err());
            assert!(resolve(usize::MAX, method).is_err());
        }
    }
}
