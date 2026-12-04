//! Game-thread identity recorded during post-engine initialization.
use std::{
    sync::OnceLock,
    thread::{self, ThreadId},
};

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

#[doc(hidden)]
pub fn log_requirement_error<T>(module: &str, marker: T, message: std::fmt::Arguments<'_>) {
    let function = unchained_log4rs::function_name(marker);
    unchained_log4rs::serror!(target: module, "{module}::{function} {message}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[crate::macros::require_game_thread]
    fn guarded_unit(called: &Cell<bool>) {
        called.set(true);
    }

    fn guarded_value() -> Option<u8> {
        crate::macros::require_game_thread_or_return!(None, "Lookup {} skipped.", 1);
        Some(42)
    }

    struct Fixture(&'static str);

    impl Fixture {
        #[crate::macros::require_game_thread(Err(self.0))]
        fn guarded_method(&self) -> Result<u8, &'static str> {
            Ok(42)
        }
    }

    #[test]
    fn guards_allow_only_the_recorded_thread() {
        let called = Cell::new(false);
        guarded_unit(&called);
        assert!(!called.get());
        assert_eq!(guarded_value(), None);
        assert_eq!(Fixture("not initialized").guarded_method(), Err("not initialized"));

        record_game_thread().unwrap();
        record_game_thread().unwrap();
        guarded_unit(&called);
        assert!(called.get());
        assert_eq!(guarded_value(), Some(42));
        assert_eq!(Fixture("unused").guarded_method(), Ok(42));

        thread::spawn(|| {
            let called = Cell::new(false);
            guarded_unit(&called);
            assert!(!called.get());
            assert_eq!(guarded_value(), None);
            assert_eq!(Fixture("wrong thread").guarded_method(), Err("wrong thread"));
            assert!(record_game_thread().is_err());
        })
        .join()
        .unwrap();
        assert!(is_game_thread());
    }
}
