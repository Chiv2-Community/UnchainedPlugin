use crate::{schema::Parameter, KismetContext};
use std::{
    num::NonZeroUsize,
    sync::{Mutex, OnceLock},
};

pub(crate) fn current_thread_id() -> u32 {
    unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

/// Resolver for a surviving, explicitly verified VM wrapper, never a C++ body.
pub struct KismetExecResolver<S = ()> {
    marker: std::marker::PhantomData<S>,
    pub owner: &'static str,
    pub member: &'static str,
    arguments: &'static [Parameter],
    result: Option<Parameter>,
    resolved: OnceLock<ResolvedExec>,
    lock: Mutex<()>,
}

struct ResolvedExec {
    address: NonZeroUsize,
    properties: Box<[usize]>,
    observation_thread: u32,
    dispatch: Option<crate::DummyDispatch>,
}

impl<S> KismetExecResolver<S> {
    /// # Safety
    /// The wrapper must step exactly these arguments, into live independent
    /// local slots lasting until its final Step returns. It must call the real
    /// original body and clean up its own temporaries. No ref/out redirection,
    /// skipped steps, custom parameter decoding, or inlined execution between
    /// arguments is supported. Reverify this contract when the binary changes.
    /// The wrapper must remain unique to this UFunction, including native
    /// functions not yet loaded at initialization.
    pub const unsafe fn new(
        owner: &'static str,
        member: &'static str,
        arguments: &'static [Parameter],
        result: Option<Parameter>,
    ) -> Self {
        Self {
            marker: std::marker::PhantomData,
            owner,
            member,
            arguments,
            result,
            resolved: OnceLock::new(),
            lock: Mutex::new(()),
        }
    }

    /// # Safety
    /// Inputs and trampoline must belong to this verified exec invocation.
    unsafe fn dispatch_dummy(
        &'static self,
        frame: *mut std::ffi::c_void,
        entry: crate::observation::EntryCallback,
        original: impl FnOnce(),
    ) {
        let state = self
            .resolved
            .get()
            .expect("exec resolver must be initialized before attachment");
        if state.observation_thread != current_thread_id() {
            original();
            return;
        }
        if self.arguments.is_empty() {
            unsafe { entry(crate::observation::Inputs::from_slots(&[])) };
            original();
            return;
        }
        match state.dispatch {
            Some(adapter) => {
                if self.result.is_some() || !unsafe { adapter(frame, self.arguments, &state.properties, entry) } {
                    original();
                }
            }
            None => original(),
        }
    }
}

impl<S: unchained_macros_core::Selector> unchained_macros_core::AddressResolver for KismetExecResolver<S> {
    type Selector = S;
    type Context = KismetContext;

    unsafe fn resolve(&self, context: &KismetContext) -> Result<NonZeroUsize, String> {
        let _guard = self.lock.lock().map_err(|_| "Exec resolver lock poisoned")?;

        if let Some(state) = self.resolved.get() {
            return Ok(state.address);
        }

        let thread = context.observation_thread;

        if thread != current_thread_id() {
            return Err("Exec observation must resolve on the context's game thread".into());
        }

        let (function, schema) = unsafe { context.reflection.find_exec_schema(self.owner, self.member) }?;

        let properties = crate::schema::validate(&function, &schema, self.arguments, self.result)
            .map_err(|error| format!("{}::{}: {error}", self.owner, self.member))?;

        let address = NonZeroUsize::new(function.exec_thunk.0).ok_or("Exec wrapper address is null")?;

        let parameters = properties.len();

        self.resolved
            .set(ResolvedExec {
                address,
                properties: properties.into_boxed_slice(),
                observation_thread: thread,
                dispatch: context.dummy_dispatch,
            })
            .map_err(|_| "Exec resolver already initialized")?;

        unchained_log4rs::sinfo!(
            "Reflected exec {}::{}: thunk {:#x}, {} arguments",
            self.owner,
            self.member,
            address.get(),
            parameters
        );

        Ok(address)
    }
}

/// Observation target for a verified dummy exec wrapper. Only entry is supported.
pub struct DummyExecTarget<E, S: unchained_macros_core::Selector = ()> {
    binding: &'static unchained_macros_core::FunctionBinding<KismetExecResolver<S>>,
    hook: unchained_macros_core::NativeHook,
    dispatcher: ExecDispatcher,
    pub entry: unchained_macros_core::CallbackSlot<
        unchained_macros_core::Callback<std::convert::Infallible, E, std::convert::Infallible>,
    >,
}

type ExecDispatcher = unsafe extern "system" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, *mut std::ffi::c_void);

impl<S: unchained_macros_core::Selector, E: Copy> DummyExecTarget<E, S> {
    /// # Safety
    /// The arguments must come from this target's live VM invocation and
    /// `entry` must decode its validated schema.
    #[doc(hidden)]
    pub unsafe fn dispatch(
        &'static self,
        context: *mut std::ffi::c_void,
        frame: *mut std::ffi::c_void,
        result: *mut std::ffi::c_void,
        entry: crate::observation::EntryCallback,
    ) {
        let original: ExecDispatcher =
            unsafe { std::mem::transmute(self.binding.address().expect("exec trampoline was published").get()) };
        let forward = || unsafe { original(context, frame, result) };
        let resolver = &self.binding.resolver.implementation;
        unsafe { resolver.dispatch_dummy(frame, entry, forward) };
    }

    /// # Safety
    /// The VM dispatcher must forward the real wrapper and invoke E only with verified live step locals.
    pub const unsafe fn new(
        binding: &'static unchained_macros_core::FunctionBinding<KismetExecResolver<S>>,
        dispatcher: ExecDispatcher,
    ) -> Self {
        Self {
            binding,
            hook: unchained_macros_core::NativeHook::new(),
            dispatcher,
            entry: unchained_macros_core::CallbackSlot::new(),
        }
    }
}

impl<S: unchained_macros_core::Selector, E: Copy + Send + Sync + 'static> unchained_macros_core::CallbackTarget
    for DummyExecTarget<E, S>
{
    type Callback = std::convert::Infallible;
    type Entry = E;
    type Exit = std::convert::Infallible;
    fn slot(
        &self,
    ) -> &unchained_macros_core::CallbackSlot<unchained_macros_core::Callback<Self::Callback, E, Self::Exit>> {
        &self.entry
    }
    fn resolver(&self) -> &'static dyn unchained_macros_core::__private::ResolverInfo {
        self.binding.resolver
    }

    unsafe fn install_hook(
        &'static self,
        _callback: unchained_macros_core::Callback<Self::Callback, E, Self::Exit>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        unsafe { self.hook.attach(self.binding, self.dispatcher as *const ()) }
    }
}

impl<S: unchained_macros_core::Selector, E: Copy + Send + Sync + 'static> unchained_macros_core::SupportsEntry
    for DummyExecTarget<E, S>
{
}
