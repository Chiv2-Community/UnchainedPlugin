//! SDK macros.
//!
//! Use `#[unchained_sdk::macros::require_game_thread]` for unit returns or pass a
//! fallback expression, e.g. `#[unchained_sdk::macros::require_game_thread(None)]`.
//! Use `unchained_sdk::macros::require_game_thread_or_return!(fallback)` inline.

pub use unchained_sdk_proc_macros::require_game_thread;

/// Log an error and return the supplied value if not on the game thread.
///
/// `require_game_thread_or_return!(None, "Session lookup skipped.");`
pub use crate::__require_game_thread_or_return as require_game_thread_or_return;

#[doc(hidden)]
#[macro_export]
macro_rules! __require_game_thread_or_return {
    ($abort:expr $(,)?) => {
        $crate::macros::require_game_thread_or_return!($abort, "Aborting function call.");
    };
    ($abort:expr, $message:literal $(, $args:expr)* $(,)?) => {
        $crate::macros::require_game_thread_or_return!(@check $abort, concat!("must run on game thread. ", $message) $(, $args)*);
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
