//! Chivalry 2 native bindings and Blueprint reflection support.
#![feature(arbitrary_self_types_pointers)]
#![allow(non_snake_case)]

#[macro_use]
extern crate unchained_macros_patternsleuth;

pub mod Chivalry2;
pub mod blueprints;
pub mod platform;
pub use platform::{current_platform, PlatformType, PLATFORM};
