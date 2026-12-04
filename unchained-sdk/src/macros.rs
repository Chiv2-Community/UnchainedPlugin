//! SDK macros.
//!
//! Use `#[unchained_sdk::macros::require_game_thread]` on functions that return
//! `()`, or `unchained_sdk::require_game_thread!(fallback)` inline.

pub use unchained_sdk_proc_macros::require_game_thread;

/// Log an error and return the supplied value if not on the game thread.
///
/// `require_game_thread!(None, "Session lookup skipped.");`
#[macro_export]
macro_rules! require_game_thread {
    ($abort:expr $(,)?) => {
        $crate::require_game_thread!($abort, "Aborting function call.");
    };
    ($abort:expr, $message:literal $(, $args:expr)* $(,)?) => {
        $crate::require_game_thread!(@check $abort, concat!("must run on game thread. ", $message) $(, $args)*);
    };
    (@check $abort:expr, $message:expr $(, $args:expr)*) => {
        if !$crate::interop::engine::thread::is_game_thread() {
            fn __unchained_function_marker() {}
            $crate::interop::engine::thread::log_requirement_error(
                module_path!(),
                __unchained_function_marker,
                format_args!($message $(, $args)*),
            );
            return $abort;
        }
    };
}
