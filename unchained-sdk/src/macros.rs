//! SDK macros.

/// Log an error and return the supplied value if not on the game thread.
///
/// Use `require_game_thread!()` for a function that returns `()`, or pass a
/// fallback and optional message: `require_game_thread!(None, "Session lookup skipped.");`
pub use crate::__require_game_thread as require_game_thread;

#[doc(hidden)]
#[macro_export]
macro_rules! __require_game_thread {
    () => {
        $crate::macros::require_game_thread!(());
    };
    ($abort:expr $(,)?) => {
        $crate::macros::require_game_thread!($abort, "Aborting function call.");
    };
    ($abort:expr, $message:literal $(, $args:expr)* $(,)?) => {
        if !$crate::interop::engine::thread::GameThread::is_current() {
            fn __unchained_function_marker() {}
            $crate::interop::engine::thread::log_requirement_error(
                module_path!(),
                __unchained_function_marker,
                format_args!(concat!("must run on game thread. ", $message) $(, $args)*),
            );
            return $abort;
        }
    };
}
