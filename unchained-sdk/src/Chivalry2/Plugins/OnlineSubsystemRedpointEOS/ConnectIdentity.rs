//! Native source unavailable locally: public EOS Connect SDK C ABI.
//! EOS_Connect_CopyIdTokenOptions and EOS_Connect_IdToken, ApiVersion 1.
use std::ffi::{c_char, c_void};
pub type Handle = *mut c_void;
pub type GetConnect = unsafe extern "C" fn(Handle) -> Handle;
pub type LoggedInCount = unsafe extern "C" fn(Handle) -> i32;
pub type LoggedInUser = unsafe extern "C" fn(Handle, i32) -> Handle;
pub type CopyToken = unsafe extern "C" fn(Handle, *const CopyOptions, *mut *mut IdToken) -> i32;
pub type ReleaseToken = unsafe extern "C" fn(*mut IdToken);
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct CopyOptions {
    pub api_version: i32,
    pub product_user_id: Handle,
}
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct IdToken {
    pub api_version: i32,
    pub product_user_id: Handle,
    pub json_web_token: *const c_char,
}
