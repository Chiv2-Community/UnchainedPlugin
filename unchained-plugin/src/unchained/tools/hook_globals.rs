use std::sync::OnceLock;
#[cfg(feature="server_registration")]
use std::sync::Mutex;
use unchained_sdk::Chivalry2::Engine::UWorld;

#[cfg(feature="mod_management")]
use crate::unchained::features::mod_management::ModManager;
#[cfg(feature="server_registration")]
use crate::unchained::features::server_browser::registration::Registration;
use crate::unchained::tools::cli_args::CLIArgs;
use parking_lot::RwLock;

pub static CLI_ARGS: OnceLock<CLIArgs> = OnceLock::new();
static GLOBALS: OnceLock<Globals> = OnceLock::new();

/// Sharing the address does not permit dereferencing it outside the game thread.
#[repr(transparent)]
pub struct SyncPtr<T>(pub *mut T);

#[derive(Debug, Default)]
pub struct Globals {
    pub world: RwLock<SyncPtr<UWorld>>,
    #[cfg(feature="server_registration")]
    pub(crate) registration: Mutex<Option<Registration>>,
    #[cfg(feature="mod_management")]
    pub mod_manager: ModManager,
}

impl<T> std::fmt::Debug for SyncPtr<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SyncPtr").field(&self.0).finish()
    }
}

unsafe impl<T> Send for SyncPtr<T> {}
unsafe impl<T> Sync for SyncPtr<T> {}

impl<T> Copy for SyncPtr<T> {}
impl<T> Clone for SyncPtr<T> {
    fn clone(&self) -> Self { *self }
}

impl<T> Default for SyncPtr<T> {
    fn default() -> Self { Self(std::ptr::null_mut()) }
}

impl Globals {
    pub fn world(&self) -> Option<*mut UWorld> {
        let ptr = self.world.read().0;
        (!ptr.is_null()).then_some(ptr)
    }

    pub fn set_world(&self, ptr: *mut UWorld) {
        *self.world.write() = SyncPtr(ptr);
    }

    pub(crate) fn invalidate_world(&self) {
        let previous = std::mem::take(&mut *self.world.write());
        if previous.0.is_null() {
            strace!("invalidated globals.world");
        } else {
            swarn!("Travel initialized before globals.world was unset.");
        }
    }
}

pub fn cli_args() -> &'static CLIArgs {
    CLI_ARGS.get().expect("CLI_ARGS not parsed yet!")
}

pub fn globals() -> &'static Globals {
    GLOBALS.get().expect("Globals not initialized")
}

pub fn globals_initialized() -> bool {
    GLOBALS.get().is_some()
}

pub fn init_globals() {
    sinfo!(
        "Platform: {} base_addr: '0x{:x?}'",
        unchained_sdk::current_platform(), *crate::unchained::startup::BASE_ADDR
    );

    if GLOBALS.set(Globals::default()).is_err() {
        serror!("Error: Globals already initialized!");
    }
    strace!("{GLOBALS:#?}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_debug_does_not_require_pointee_debug() {
        struct NoDebug;
        let pointer = SyncPtr::<NoDebug>::default();
        assert_eq!(format!("{pointer:?}"), format!("SyncPtr({:?})", pointer.0));
    }
}
