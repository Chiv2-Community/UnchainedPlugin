#![doc = include_str!("../README.md")]
#![doc = include_str!("../resolver-declarations.md")]
#![doc = include_str!("../patches.md")]
#![doc = include_str!("../detours.md")]

pub use backend::{startup_resolvers, OffsetProvider, PatternsleuthResolver, RequiredResolver, ScanContext, ScanRoot};
pub use context::SelectorContextExt;
pub use unchained_macros_patternsleuth_impl::define_pattern_resolver;

mod backend;
mod context;
mod custom_resolver;
mod signatures;

#[doc(hidden)]
pub mod __private {

    pub use crate::context::context_selector;
    pub use crate::custom_resolver::single_address;
    pub use crate::signatures::scan_unique;
    pub use unchained_macros_core::__private::*;
}
