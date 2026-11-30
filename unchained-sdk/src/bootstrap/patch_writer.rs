//! In-process Windows backend for the patch API.
use unchained_macros_core::{PatchWriter, WriteValue};
use windows::Win32::System::{Diagnostics::Debug::FlushInstructionCache, Threading::GetCurrentProcess};

pub(super) struct NativePatchWriter;

unsafe fn edit(address: u64, len: usize, write: impl FnOnce(*mut u8)) -> Result<(), String> {
    if len == 0 {
        return Ok(());
    }
    let dst = address as *mut u8;
    let _guard = unsafe { region::protect_with_handle(dst, len, region::Protection::READ_WRITE_EXECUTE) }
        .map_err(|e| e.to_string())?;
    write(dst);
    unsafe { FlushInstructionCache(GetCurrentProcess(), Some(dst.cast()), len) }.map_err(|e| e.to_string())
}

impl PatchWriter for NativePatchWriter {
    unsafe fn bytes(&mut self, address: u64, bytes: &[u8]) -> Result<(), String> {
        unsafe {
            edit(address, bytes.len(), |dst| {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len())
            })
        }
    }
    unsafe fn nop(&mut self, address: u64, count: usize) -> Result<(), String> {
        unsafe { edit(address, count, |dst| std::ptr::write_bytes(dst, 0x90, count)) }
    }
    unsafe fn write(&mut self, address: u64, value: &WriteValue) -> Result<(), String> {
        unsafe {
            edit(address, value.size(), |dst| {
                std::ptr::copy_nonoverlapping(value.as_ptr(), dst, value.size())
            })
        }
    }
}
