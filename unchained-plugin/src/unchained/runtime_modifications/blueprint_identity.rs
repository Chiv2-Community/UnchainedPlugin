//! Optional Blueprint identity overrides. The original exec consumes the frame.
use std::ffi::c_void;
use unchained_sdk::Chivalry2::Engine::UKismetSystemLibrary;

macro_rules! identity_hook {
    ($method:ident, $hook:ident, $force:literal) => {
        #[unchained_macros_core::bind_func_detour(UKismetSystemLibrary::$method)]
        unsafe fn $hook(context: *mut c_void, frame: *mut c_void, result: *mut c_void) {
            unsafe { UKismetSystemLibrary::$method(context, frame, result) };
            if cfg!(feature = $force) && !result.is_null() {
                unsafe { result.cast::<u8>().write(1) };
            }
        }
    };
}

identity_hook!(execIsServer, exec_is_server, "force_kismet_is_server");
identity_hook!(execIsStandalone, exec_is_standalone, "force_kismet_is_standalone");
identity_hook!(execIsDedicatedServer, exec_is_dedicated_server, "force_kismet_is_dedicated_server");
