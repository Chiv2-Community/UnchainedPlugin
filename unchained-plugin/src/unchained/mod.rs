//! Plugin behavior layered on the native model.

pub mod logging;
pub(crate) mod banner;
pub mod blueprints;
pub mod commands;
pub mod events;
pub mod features;
pub mod modules;
pub mod resolver_cache;
pub mod runtime_modifications;
pub mod scan;
pub(crate) mod saved_dir;
#[cfg(windows)]
pub(crate) mod seh;
pub(crate) mod startup;
#[cfg(test)]
pub mod test_utils;
pub mod tools;
