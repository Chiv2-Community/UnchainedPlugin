//! Capture EOS platform lifetime without changing authentication or credentials.
use parking_lot::Mutex;
use std::{
    ffi::{c_void, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    sync::OnceLock,
};
use unchained_sdk::Chivalry2::Plugins::OnlineSubsystemRedpointEOS::ConnectIdentity::*;
use windows::{
    core::{s, PCSTR, PCWSTR},
    Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{
            GetModuleFileNameW, GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        },
    },
};

struct Api {
    get_connect: GetConnect,
    user_count: LoggedInCount,
    user: LoggedInUser,
    copy_token: CopyToken,
    release_token: ReleaseToken,
}
static API: OnceLock<Api> = OnceLock::new();
static PLATFORMS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
type Create = unsafe extern "C" fn(*const c_void) -> Handle;
type Release = unsafe extern "C" fn(Handle);
static CREATE: OnceLock<retour::GenericDetour<Create>> = OnceLock::new();
static RELEASE: OnceLock<retour::GenericDetour<Release>> = OnceLock::new();
unsafe extern "C" fn created(options: *const c_void) -> Handle {
    let handle = unsafe { CREATE.get().expect("published EOS create hook").call(options) };
    if !handle.is_null() {
        let mut known = PLATFORMS.lock();
        if known.len() < 16 && !known.contains(&(handle as usize)) {
            known.push(handle as usize);
        }
    }
    handle
}
unsafe extern "C" fn released(handle: Handle) {
    // Copying holds this lock; release cannot invalidate an in-use platform.
    PLATFORMS.lock().retain(|known| *known != handle as usize);
    unsafe {
        RELEASE.get().expect("published EOS release hook").call(handle);
    }
}
unsafe fn export(module: HMODULE, name: PCSTR) -> Result<usize, &'static str> {
    unsafe { GetProcAddress(module, name) }
        .map(|address| address as usize)
        .ok_or("Required EOS identity API unavailable")
}
/// Install before the first EOS platform creation. Late injection fails closed.
pub unsafe fn install() -> Result<(), Box<dyn std::error::Error>> {
    let mut path = vec![0u16; 32768];
    let length = unsafe { GetModuleFileNameW(None, &mut path) } as usize;
    if length == 0 || length >= path.len() {
        return Err("Game executable path unavailable".into());
    }
    let path = std::path::PathBuf::from(OsString::from_wide(&path[..length]));
    let path = path
        .parent()
        .ok_or("Game directory unavailable")?
        .join("RedpointEOS/EOSSDK-Win64-Shipping.dll");
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let module = unsafe {
        LoadLibraryExW(
            PCWSTR(path.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
    }?;
    let api = Api {
        get_connect: unsafe {
            std::mem::transmute::<usize, GetConnect>(export(module, s!("EOS_Platform_GetConnectInterface"))?)
        },
        user_count: unsafe {
            std::mem::transmute::<usize, LoggedInCount>(export(module, s!("EOS_Connect_GetLoggedInUsersCount"))?)
        },
        user: unsafe {
            std::mem::transmute::<usize, LoggedInUser>(export(module, s!("EOS_Connect_GetLoggedInUserByIndex"))?)
        },
        copy_token: unsafe { std::mem::transmute::<usize, CopyToken>(export(module, s!("EOS_Connect_CopyIdToken"))?) },
        release_token: unsafe {
            std::mem::transmute::<usize, ReleaseToken>(export(module, s!("EOS_Connect_IdToken_Release"))?)
        },
    };
    let create = unsafe {
        std::mem::transmute::<usize, unsafe extern "C" fn(*const c_void) -> Handle>(export(
            module,
            s!("EOS_Platform_Create"),
        )?)
    };
    let release = unsafe {
        std::mem::transmute::<usize, unsafe extern "C" fn(Handle)>(export(module, s!("EOS_Platform_Release"))?)
    };
    API.set(api).map_err(|_| "EOS identity adapter already installed")?;
    unsafe {
        let create = retour::GenericDetour::new(create, created as Create)?;
        let release = retour::GenericDetour::new(release, released as Release)?;
        CREATE.set(create).map_err(|_| "EOS create hook already installed")?;
        RELEASE.set(release).map_err(|_| "EOS release hook already installed")?;
        let create = CREATE.get().expect("published EOS create hook");
        let release = RELEASE.get().expect("published EOS release hook");
        release.enable()?;
        if let Err(error) = create.enable() {
            let _ = release.disable();
            return Err(error.into());
        }
    }
    Ok(())
}
struct OwnedToken<'a> {
    token: *mut IdToken,
    api: &'a Api,
}
impl Drop for OwnedToken<'_> {
    fn drop(&mut self) {
        if !self.token.is_null() {
            unsafe {
                (self.api.release_token)(self.token);
            }
        }
    }
}
/// Game thread only. The backend must verify this identity-only JWT.
pub unsafe fn copy_local_id_token() -> Option<String> {
    let api = API.get()?;
    if !CREATE.get()?.is_enabled() || !RELEASE.get()?.is_enabled() {
        return None;
    }
    let platforms = PLATFORMS.lock();
    let mut result = None;
    for platform in platforms.iter().copied() {
        let connect = unsafe { (api.get_connect)(platform as Handle) };
        if connect.is_null() {
            continue;
        }
        let count = unsafe { (api.user_count)(connect) };
        if count == 0 {
            continue;
        }
        if count != 1 || result.is_some() {
            return None;
        }
        let user = unsafe { (api.user)(connect, 0) };
        if user.is_null() {
            return None;
        }
        let options = CopyOptions {
            api_version: 1,
            product_user_id: user,
        };
        let mut token = OwnedToken {
            token: std::ptr::null_mut(),
            api,
        };
        if unsafe { (api.copy_token)(connect, &options, &mut token.token) } != 0 {
            return None;
        }
        let native = unsafe { token.token.as_ref()? };
        if native.api_version != 1 || native.product_user_id != user || native.json_web_token.is_null() {
            return None;
        }
        let mut bytes = Vec::new();
        for index in 0..=16384 {
            let byte = unsafe { native.json_web_token.add(index).read() } as u8;
            if byte == 0 {
                break;
            }
            if index == 16384 {
                return None;
            }
            bytes.push(byte);
        }
        let value = String::from_utf8(bytes).ok()?;
        if value.is_empty() {
            return None;
        }
        result = Some(value);
    }
    result
}
