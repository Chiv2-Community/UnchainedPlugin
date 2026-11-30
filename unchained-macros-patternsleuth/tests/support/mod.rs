pub mod image;

pub use image::{image, TEXT};

#[unchained_macros_core::resolver_selection_key(require = [First, Second], fallback = Shared)]
#[derive(Debug)]

pub enum Flavor {
    First,
    Second,
    Shared,
}
