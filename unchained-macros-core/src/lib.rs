#![doc = include_str!("../README.md")]

pub use unchained_macros_core_impl::{
    bind_func_detour, bind_func_entry_listener, bind_func_exit_listener, bind_resolved_func, bind_resolved_value,
    register_patch, resolver_selection_key, runtime_bindings,
};

mod binding;
mod detour;
mod listener;
mod patch;
#[cfg(windows)]
mod windows_writer;
#[cfg(windows)]
pub use windows_writer::WindowsPatchWriter;
mod registry;
mod resolver;
mod selection;
mod target;

pub use target::{NativeTarget, SupportsDetour};

pub use binding::{
    binding_inventory_for, function_is_bound_for, has_value_binding, initialize_bindings_for,
    initialize_value_bindings, require_function_bindings_for, value_inventory_for, FunctionBinding, NativeGlobal,
    NativeSignature, ResolvedAddress, ValueBinding, ValueRegistration,
};

pub use detour::{detour_is_attached, NativeHook};
pub use listener::{
    attach_hooks_for, isolate_observer, listener_inventory_for, listener_is_attached,
    validate_callback_registrations_for, Callback, CallbackSlot, CallbackTarget, ListenerAction, ListenerRegistration,
    SupportsEntry, SupportsExit,
};

pub use patch::{
    apply_patches_for, validate_patch_registrations, CheckedEdit, Patch, PatchApplication, PatchPhase, PatchState,
    PatchWriter, WriteValue,
};

pub use registry::{detour_inventory_for, patch_inventory_for, DetourInfo, DetourRegistration, PatchRegistration};
pub use resolver::{resolver_inventory_for, supports_resolver_for, AddressResolver, Resolver};
pub use selection::{ResolverDeclaration, Selector};

#[doc(hidden)]
pub mod __private {

    pub use crate::target::detour_signature;

    pub use crate::binding::{FunctionInfo, ValueInfo};
    pub use crate::detour::claim_detour_address;
    pub use crate::patch::validate_patch_coverage;
    pub use crate::registry::PatchInfo;
    pub use crate::resolver::ResolverInfo;
    pub use crate::selection::selected_key;

    pub use inventory;
    pub use paste;
    pub use retour;
    pub use unchained_log4rs::serror;
}
