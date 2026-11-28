#[macro_use]
mod macros;
#[doc(hidden)]
pub mod inline;

#[cfg(windows)]
pub mod backend;
#[cfg(windows)]
pub mod console;
#[cfg(windows)]
pub use backend::init;
#[cfg(all(windows, feature = "syslog-client"))]
pub mod syslog;

#[doc(hidden)]
pub use inventory as __inventory;
#[doc(hidden)]
pub use log as __log;
#[cfg(all(windows, test))]
mod test_resources;
#[cfg(all(windows, test))]
mod tests;

#[doc(hidden)]
pub fn function_name<T>(_: T) -> &'static str {
    // The local marker belongs to the call site, including inside async/closures.
    std::any::type_name::<T>()
        .strip_suffix("::__unchained_function_marker")
        .unwrap_or("???")
        .rsplit("::")
        .find(|segment| *segment != "{{closure}}")
        .unwrap_or("???")
}
