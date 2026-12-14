use crate::{
    exec_binding,
    exec_thunk::BodyCall,
    rpc::{self, LiveThunkAddress, ReceiverScan, RpcSlots},
    BindingTarget, DummyDispatch, ExecEnvironment, FunctionMetadata, KismetReflectionResolver, Reflection,
    VirtualMethod,
};
use std::collections::{BTreeMap, HashMap};
use unchained_macros_core::{FunctionBinding, Selector};

/// Game-thread reflection adapter and executable environment.
pub struct KismetContext {
    prepared_functions: HashMap<(&'static str, &'static str), PreparedFunction>,
    sender_offsets: Result<rpc::RpcSenderOffsets, String>,
    receiver_slots: HashMap<ReceiverScan, Result<rpc::Receiver, String>>,
    interfaces: HashMap<&'static str, InterfaceVtable>,
    pub(super) reflection: Box<dyn Reflection>,
    pub(super) dummy_dispatch: Option<DummyDispatch>,
    pub(super) environment: ExecEnvironment,
    pub(super) observation_thread: u32,
    _game_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

struct InterfaceVtable {
    table: *const usize,
    bytes: usize,
}

#[derive(Clone, Copy)]
pub(super) struct PreparedFunction {
    pub metadata: FunctionMetadata,
    arguments: u8,
    body: Option<BodyCall>,
}

impl PreparedFunction {
    pub(super) unsafe fn body(&self, environment: ExecEnvironment) -> Result<BodyCall, String> {
        match self.body {
            Some(body) => Ok(body),
            None => unsafe { environment.resolve_body_call(self.metadata, self.arguments) },
        }
    }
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
            sender_offsets: Ok(HashMap::new()),
            receiver_slots: Default::default(),
            interfaces: HashMap::new(),
            dummy_dispatch: None,
            environment,
            observation_thread: exec_binding::current_thread_id(),
            _game_thread: std::marker::PhantomData,
        }
    }

    /// Register a single native implementation before reflected discovery.
    /// # Safety
    /// `instance` must point to the native interface subobject. Its vtable must
    /// remain readable for `bytes` while the context lives. All calls for this
    /// owner must use the same implementation.
    pub unsafe fn register_interface<T>(
        &mut self,
        owner: &'static str,
        instance: *const T,
        bytes: usize,
    ) -> Result<(), String> {
        if instance.is_null() || self.interfaces.contains_key(owner) {
            return Err(format!("Missing or duplicate interface for {owner}"));
        }
        let table = unsafe { instance.cast::<*const usize>().read() };
        if table.is_null() || bytes == 0 || bytes % size_of::<usize>() != 0 {
            return Err(format!("Invalid interface vtable for {owner}"));
        }
        self.interfaces.insert(owner, InterfaceVtable { table, bytes });
        Ok(())
    }

    /// Discover virtual slots together before publishing the selected reflected bindings.
    /// Discovery requires the configured module to be the process executable.
    /// # Safety
    /// Run on the game thread with native callers quiescent, after reflection is ready.
    pub unsafe fn initialize_reflected_bindings<S: Selector>(&mut self, selector: S) -> Result<(), String> {
        use unchained_macros_core::{initialize_selected_bindings, selected_bindings_for};
        let bindings: Vec<_> = selected_bindings_for::<KismetReflectionResolver<S>>(selector).collect();
        let result = unsafe { self.prepare_discovery(&bindings) }
            .and_then(|()| unsafe { initialize_selected_bindings(self, bindings) });
        self.prepared_functions.clear();
        self.receiver_slots.clear();
        self.sender_offsets = Ok(HashMap::new());
        result
    }

    unsafe fn prepare_discovery<S: Selector>(
        &mut self,
        bindings: &[&FunctionBinding<KismetReflectionResolver<S>>],
    ) -> Result<(), String> {
        let mut first_scan = None;
        let mut receiver_thunks = BTreeMap::new();
        let mut senders = BTreeMap::new();
        for &binding in bindings {
            let resolver = &binding.resolver.implementation;
            if resolver.address.get().is_some()
                || matches!(resolver.target, BindingTarget::Native | BindingTarget::Exec)
            {
                continue;
            }
            let prepared = unsafe { self.prepare(resolver) }.map_err(|e| binding.format_error(e))?;
            let function = self
                .prepared_functions
                .entry((resolver.owner, resolver.member))
                .or_insert(prepared);
            let interface_arguments = match resolver.target {
                BindingTarget::Instance if self.interfaces.contains_key(resolver.owner) => Some(function.arguments),
                BindingTarget::Instance => {
                    let body = unsafe { function.body(self.environment) }.map_err(|e| binding.format_error(e))?;
                    function.body = Some(body);
                    if matches!(body, BodyCall::Direct(_)) {
                        continue;
                    }
                    None
                }
                _ => None,
            };
            first_scan.get_or_insert(binding);
            if matches!(resolver.target, BindingTarget::Sender) {
                if senders
                    .insert(resolver.member, resolver.owner)
                    .is_some_and(|owner| owner != resolver.owner)
                {
                    return Err(binding.format_error("RPC sender name is shared by multiple reflected classes"));
                }
            } else {
                let scan = ReceiverScan {
                    thunk: function.metadata.exec_thunk,
                    interface_arguments,
                };
                receiver_thunks.entry(scan).or_insert(binding);
            }
        }
        let Some(first) = first_scan else { return Ok(()) };
        let image = read_discovery_image(self.environment.module_base).map_err(|e| first.format_error(e))?;
        if !receiver_thunks.is_empty() {
            let environment = self.environment;
            self.receiver_slots = patternsleuth::resolvers::eval(&image, |ctx| {
                Box::pin(async {
                    let mut slots = HashMap::with_capacity(receiver_thunks.len());
                    for (scan, binding) in receiver_thunks {
                        let address = unsafe { environment.image_thunk_address(scan.thunk, image.base_address) }
                            .map_err(|e| binding.format_error(e))?;
                        slots.insert(scan, rpc::resolve_receiver_slots(ctx, address, scan, environment).await);
                    }
                    Ok::<_, String>(slots)
                })
            })?;
        }
        if !senders.is_empty() {
            self.sender_offsets = unsafe {
                self.reflection
                    .rpc_sender_offsets(&image, self.environment.module_base, &senders)
            };
        }
        Ok(())
    }

    pub(super) unsafe fn find_rpc_sender_address(&self, member: &str) -> Result<usize, String> {
        let offset = self
            .sender_offsets
            .as_ref()
            .map_err(Clone::clone)?
            .get(member)
            .cloned()
            .ok_or("RPC sender discovery was not prepared")??;
        let offset = usize::try_from(offset).map_err(|_| "Invalid RPC sender offset")?;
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

    pub(super) unsafe fn prepare<S>(&self, resolver: &KismetReflectionResolver<S>) -> Result<PreparedFunction, String> {
        let (owner, member) = (resolver.owner, resolver.member);
        let cached = self.prepared_functions.get(&(owner, member));
        let metadata = match cached {
            Some(function) => function.metadata,
            None => unsafe { self.reflection.find_function(owner, member)? },
        };
        let arguments = resolver
            .validate(&metadata)
            .map_err(|error| format!("{owner}::{member}: {error}"))?;
        Ok(PreparedFunction {
            metadata,
            arguments,
            body: cached.and_then(|f| f.body),
        })
    }

    pub(super) unsafe fn instance_address(&self, owner: &str, function: PreparedFunction) -> Result<usize, String> {
        if let Some(interface) = self.interfaces.get(owner) {
            let receiver = self.receiver(function.metadata.exec_thunk, Some(function.arguments))?;
            let RpcSlots::RpcVTableOffset(slot) = receiver.slots else {
                return Err("Expected one interface call".into());
            };
            if slot >= interface.bytes || slot % size_of::<usize>() != 0 {
                return Err(format!("Invalid interface slot {slot:#x} for {owner}"));
            }
            let target = unsafe { interface.table.byte_add(slot).read() };
            unsafe { self.environment.verify_vtable_target(target)? };
            return Ok(target);
        }
        match unsafe { function.body(self.environment)? } {
            BodyCall::Direct(address) => Ok(address),
            BodyCall::Indirect { offset } => {
                let receiver = self.receiver(function.metadata.exec_thunk, None)?;
                if receiver.call_offset != offset {
                    return Err("Native dispatch does not match the primary-vtable call".into());
                }
                unsafe { self.virtual_method_address(owner, receiver.slots, VirtualMethod::Implementation, false) }
            }
        }
    }

    pub(super) fn receiver(
        &self,
        thunk: LiveThunkAddress,
        interface_arguments: Option<u8>,
    ) -> Result<rpc::Receiver, String> {
        let scan = ReceiverScan {
            thunk,
            interface_arguments,
        };
        self.receiver_slots.get(&scan).cloned().ok_or_else(|| {
            format!(
                "No prepared virtual slots at {:#x}; call initialize_reflected_bindings first",
                thunk.0
            )
        })?
    }

    /// Select a discovered slot and verify its concrete target on the class default object.
    pub(super) unsafe fn virtual_method_address(
        &self,
        owner: &str,
        slots: RpcSlots,
        method: VirtualMethod,
        with_validation: bool,
    ) -> Result<usize, String> {
        use RpcSlots::{RpcVTableOffset, ValidatedRpcVTableOffsets};
        let slot = match (slots, with_validation, method) {
            (RpcVTableOffset(offset), false, VirtualMethod::Implementation) => offset,
            (ValidatedRpcVTableOffsets { implementation, .. }, true, VirtualMethod::Implementation) => implementation,
            (ValidatedRpcVTableOffsets { validator, .. }, true, VirtualMethod::Validator) => validator,
            (RpcVTableOffset(_), _, _) => {
                return Err("Expected two calls through the instance's primary vtable, found one".into())
            }
            (ValidatedRpcVTableOffsets { .. }, false, _) => {
                return Err("Expected one call through the instance's primary vtable, found two. For a validated RPC, use #[rpc(with_validation = true)].".into());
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

    core::arch::global_asm!(".text", ".globl kismet_test_leaf", "kismet_test_leaf:", "ret");
    unsafe extern "C" {
        fn kismet_test_leaf();
    }

    struct Slot {
        offset: usize,
        target: usize,
    }
    unsafe impl Reflection for Slot {
        unsafe fn find_function(&self, _: &str, _: &str) -> Result<FunctionMetadata, String> {
            unreachable!()
        }
        unsafe fn default_object_slot(&self, _: &str, slot: usize) -> Result<usize, String> {
            assert_eq!(slot, self.offset);
            Ok(self.target)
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
        let body = rpc_vtable_targets_require_executable_memory_but_not_unwind_records as *const () as usize;
        let leaf = kismet_test_leaf as *const () as usize;
        let mut image = 0;
        assert!(unsafe { RtlLookupFunctionEntry(leaf as u64, &mut image, None) }.is_null());
        assert!(!unsafe { RtlLookupFunctionEntry(body as u64, &mut image, None) }.is_null());
        let env = ExecEnvironment {
            module_base: image as usize,
            frame_step: 0,
            frame_step_explicit: 0,
            frame_code_offset: 0,
        };
        let slots = RpcSlots::ValidatedRpcVTableOffsets {
            validator: 8,
            implementation: 16,
        };
        let resolve = |target, method, offset| {
            let context = unsafe { KismetContext::new(Slot { offset, target }, env) };
            unsafe { context.virtual_method_address("Fixture", slots, method, true) }
        };
        assert_eq!(resolve(body, VirtualMethod::Validator, 8), Ok(body));
        assert_eq!(resolve(leaf, VirtualMethod::Implementation, 16), Ok(leaf));
        assert!(resolve(image as usize, VirtualMethod::Implementation, 16).is_err());
        assert!(resolve(usize::MAX, VirtualMethod::Validator, 8).is_err());
    }
}
