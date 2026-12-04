//! Game-thread identity recorded during post-engine initialization.
use std::{
    sync::OnceLock,
    thread::{self, ThreadId},
};

pub struct GameThread {
    id: OnceLock<ThreadId>,
}

impl GameThread {
    fn global() -> &'static Self {
        static GAME_THREAD: GameThread = GameThread { id: OnceLock::new() };
        &GAME_THREAD
    }

    pub(crate) fn record() -> Result<(), String> {
        let current = thread::current().id();
        if *Self::global().id.get_or_init(|| current) == current {
            Ok(())
        } else {
            Err("SDK post-engine initialization ran on a different thread".into())
        }
    }

    /// Returns false until the SDK has recorded the game thread.
    pub fn is_current() -> bool {
        Self::global().id.get().is_some_and(|id| *id == thread::current().id())
    }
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

    fn guarded_unit(called: &Cell<bool>) {
        crate::macros::require_game_thread!();
        called.set(true);
    }

    fn guarded_value() -> Option<u8> {
        crate::macros::require_game_thread!(None, "Lookup {} skipped.", 1);
        Some(42)
    }

    struct Fixture(&'static str);

    impl Fixture {
        fn guarded_method(&self) -> Result<u8, &'static str> {
            crate::macros::require_game_thread!(Err(self.0));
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

        GameThread::record().unwrap();
        GameThread::record().unwrap();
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
            assert!(GameThread::record().is_err());
        })
        .join()
        .unwrap();
        assert!(GameThread::is_current());
    }
}
