//! Chivalry 2 native bindings and Blueprint reflection support.
#![feature(arbitrary_self_types_pointers)]
#![allow(non_snake_case)]

#[macro_use]
extern crate unchained_macros_patternsleuth;

pub mod Chivalry2;
mod blueprints;
mod bootstrap;
pub use bootstrap::EngineInitCallback as PostEngineInitCallback;
pub use bootstrap::{initialize, EngineInitCallback};
pub mod interop;
pub mod macros;
pub mod platform;
pub use platform::{current_platform, PlatformType, PLATFORM};

// Declare platform type as the selector type used for resolvers
// The selector type is used for declaring differing resolvers for differing
// builds. In our case, steam/egs/xbox all have their own unique binary builds
// and as such, each may need a different resolver. So PlatformType is uesd as
// that differentiator.
pub type BindingSelector = PlatformType;
