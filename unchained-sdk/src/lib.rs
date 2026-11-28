//! Chivalry 2 native bindings and Blueprint reflection support.
#![feature(arbitrary_self_types_pointers)]
#![allow(non_snake_case)]

#[macro_use]
extern crate unchained_macros_patternsleuth;

pub mod Chivalry2;
pub mod blueprints;
pub mod platform;
pub use platform::{current_platform, PlatformType, PLATFORM};

use unchained_macros_core::SelectorSnapshot;

/// # Safety
/// Install hooks only after resolving bindings while native callers are quiescent.
pub unsafe fn attach_hooks_for<R: unchained_macros_core::AddressResolver>(
    snapshot: &SelectorSnapshot,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    unchained_log4rs::sdebug!("Attaching hooks via auto-discovery:");
    unchained_macros_core::validate_callback_registrations_for::<R>(snapshot)?;

    for hook in unchained_macros_core::detour_inventory_for::<R>() {
        if !hook.resolver().supports(snapshot) || hook.is_attached() {
            continue;
        }
        if unsafe { hook.attach()? } {
            unchained_log4rs::sinfo!("☑ {} attached", hook.name());
        }
    }

    for listener in unchained_macros_core::listener_inventory_for::<R>() {
        if !listener.resolver().supports(snapshot) || listener.is_attached() {
            continue;
        }
        if unsafe { listener.attach()? } {
            unchained_log4rs::sinfo!("☑ {} listener attached", listener.name);
        }
    }

    Ok(())
}
