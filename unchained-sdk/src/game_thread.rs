//! Game-thread identity recorded during post-engine initialization.
//!
//! Use `#[unchained_sdk::game_thread::require_game_thread]` on functions that
//! return `()`, or `unchained_sdk::require_game_thread!(fallback)` inline.
use std::{
    sync::OnceLock,
    thread::{self, ThreadId},
};

pub use unchained_sdk_proc_macros::require_game_thread;

static GAME_THREAD: OnceLock<ThreadId> = OnceLock::new();

pub(crate) fn record_game_thread() -> Result<(), String> {
    let current = thread::current().id();
    if *GAME_THREAD.get_or_init(|| current) == current {
        Ok(())
    } else {
        Err("SDK post-engine initialization ran on a different thread".into())
    }
}

/// Returns false until the SDK has recorded the game thread.
pub fn is_game_thread() -> bool {
    GAME_THREAD.get().is_some_and(|id| *id == thread::current().id())
}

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
        if !$crate::is_game_thread() {
            fn __unchained_function_marker() {}
            $crate::__private::serror!(
                "{}::{} {}",
                module_path!(),
                $crate::__private::function_name(__unchained_function_marker),
                format_args!($message $(, $args)*)
            );
            return $abort;
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[crate::game_thread::require_game_thread]
    fn guarded_unit(called: &Cell<bool>) {
        called.set(true);
    }

    fn guarded_value() -> Option<u8> {
        crate::require_game_thread!(None, "Lookup {} skipped.", 1);
        Some(42)
    }

    #[test]
    fn guards_allow_only_the_recorded_thread() {
        let called = Cell::new(false);
        guarded_unit(&called);
        assert!(!called.get());
        assert_eq!(guarded_value(), None);

        record_game_thread().unwrap();
        record_game_thread().unwrap();
        guarded_unit(&called);
        assert!(called.get());
        assert_eq!(guarded_value(), Some(42));

        thread::spawn(|| {
            let called = Cell::new(false);
            guarded_unit(&called);
            assert!(!called.get());
            assert_eq!(guarded_value(), None);
            assert!(record_game_thread().is_err());
        })
        .join()
        .unwrap();
        assert!(is_game_thread());
    }
}
