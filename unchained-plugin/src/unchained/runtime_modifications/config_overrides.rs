//! Profile-specific configuration loading.

use unchained_sdk::Chivalry2::Engine::{EClassFlags, FString, UClass, UObject, TCHAR};
use crate::unchained::features::config_overrides::{
    resolve_profile_override_paths_for_config, LOAD_CONFIG_REENTRY,
};
use crate::unchained::tools::hook_globals::{cli_args, globals_initialized};
use std::ffi::c_void;

#[unchained_macros_core::bind_func_detour(UObject::LoadConfig, || cli_args().unchained_profile_location.is_some())]
pub(crate) unsafe fn load_config_detour(
    this: *mut UObject,
    config_class: *mut UClass,
    filename: *mut TCHAR,
    propagation_flags: u32,
    property_to_load: *mut c_void,
) {
    let filenames = override_paths(this, filename);
    if !filenames.is_empty() {
        LOAD_CONFIG_REENTRY.with(|state| state.set(true));
    }
    this.LoadConfig(config_class, filename, propagation_flags, property_to_load);
    if filenames.is_empty() {
        return;
    }
    for name in filenames {
        match widestring::U16CString::from_str(&name) {
            Ok(path) => this.LoadConfig(config_class, path.as_ptr() as *mut TCHAR, propagation_flags, property_to_load),
            Err(_error) => {
                #[cfg(feature = "config_overrides_verbose_hooks")]
                swarn!("Skipping invalid override path {name}: {_error}");
            }
        }
    }
    LOAD_CONFIG_REENTRY.with(|state| state.set(false));
}

unsafe fn override_paths(this: *mut UObject, filename: *mut TCHAR) -> Vec<String> {
    if LOAD_CONFIG_REENTRY.with(|state| state.get()) || !globals_initialized() {
        return vec![];
    }
    let object = &(*this).uobject_base_utility;
    let class = object.uobject_base.class_private as *mut UClass;
    // GetConfigName is fatal for classes without CLASS_Config.
    if class.is_null() || (*class).class_flags & EClassFlags::CLASS_Config.bits() == 0 {
        return vec![];
    }
    let name = (!filename.is_null())
        .then(|| widestring::U16CStr::from_ptr_str(filename).to_string_lossy())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| {
            let mut storage = FString::default();
            class.GetConfigName(&mut storage).as_ref().unwrap_or(&storage).to_string()
        });
    resolve_profile_override_paths_for_config(Some(&name), Some(&object.get_path_name(None)))
}
