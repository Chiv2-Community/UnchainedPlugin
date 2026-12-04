//! Chivalry 2 native bindings and Blueprint reflection support.
#![feature(arbitrary_self_types_pointers)]
#![allow(non_snake_case)]

extern crate self as unchained_sdk;

#[macro_use]
extern crate unchained_macros_patternsleuth;

pub mod Chivalry2;
mod blueprints;
mod bootstrap;
pub use bootstrap::{initialize, PostEngineInitCallback};
pub mod game_thread;
pub use game_thread::is_game_thread;
pub mod platform;
pub use platform::{current_platform, PlatformType, PLATFORM};

// Declare platform type as the selector type used for resolvers
// The selector type is used for declaring differing resolvers for differing
// builds. In our case, steam/egs/xbox all have their own unique binary builds
// and as such, each may need a different resolver. So PlatformType is uesd as
// that differentiator.
pub type BindingSelector = PlatformType;

#[doc(hidden)]
pub mod __private {
    pub use unchained_log4rs::{function_name, serror};
}
