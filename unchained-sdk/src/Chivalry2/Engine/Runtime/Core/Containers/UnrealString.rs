//! Native source: <https://github.com/EpicGames/UnrealEngine/blob/4.25-plus/Engine/Source/Runtime/Core/Public/Containers/UnrealString.h>.

#![allow(private_interfaces)]
use crate::Chivalry2::Engine::{TArray, TCHAR};
use ::windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use ::windows::Win32::System::Threading::GetCurrentProcess;
use std::mem::{size_of, size_of_val};
// UTF-16 storage units, including the terminator.
const MAX_STRING_STORAGE_LIMIT: usize = 1024 * 1024;

define_pattern_resolver!(FString__AppendChars, [
    "45 85 C0 0F 84 89 00 00 00 48 89 5C 24 18 48 89 6C 24 20 56 48 83 EC 20 48 89 7C 24 30 48 8B EA 48 63 79 08 48 8B D9 4C 89 74 24 38 45 33 F6 85 FF 49 63 F0 41 8B C6 0F 94 C0 03 C7 03 C6 89 41 08 3B 41 0C 7E 07 8B D7 E8 ?? ?? ?? ?? 85 FF 49 8B C6 48 8B CF 48 8B D5 0F 95 C0 48 2B C8 48 8B 03 48 8D 1C 36 4C 8B C3 48 8D 3C 48 48 8B CF E8 ?? ?? ?? ?? 48 8B 6C 24 48 66 44 89 34 3B 4C 8B 74 24 38 48 8B 7C 24 30 48 8B 5C 24 40 48 83 C4 20 5E C3" // Universal
]);

define_pattern_resolver!(
    FString__Find,
    ["48 89 5C 24 10 48 89 74 24 18 48 89 7C 24 20 41 54 41 56 41 57 48 83 EC 50 45 8B E1 48 8B FA 4C 8B F1"]
);

define_pattern_resolver!(
    FString__ParseIntoArray,
    ["44 88 4C 24 20 53 55 56 57 41 55 41 57 48 83 EC 28 48 8B FA 48 8B D9"]
);

#[unchained_macros_core::runtime_bindings]
#[derive(Debug, Default)]
#[repr(C)]
pub struct FString {
    data: TArray<TCHAR>,
}

const _: () = {
    assert!(std::mem::size_of::<FString>() == 0x10);
    assert!(std::mem::align_of::<FString>() == 8);
    assert!(std::mem::offset_of!(FString, data) == 0);
};

#[unchained_macros_core::runtime_bindings]
impl FString {
    pub fn new() -> Self {
        Self::default()
    }

    /// Native storage length, including the terminator when present.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn as_ptr(&self) -> *const TCHAR {
        self.data.as_ptr()
    }

    pub fn as_slice(&self) -> &[TCHAR] {
        self.data.as_slice()
    }

    fn trim_trailing_nuls(slice: &[TCHAR]) -> &[TCHAR] {
        let last_non_nul = slice.iter().rposition(|&code_unit| code_unit != 0);
        match last_non_nul {
            Some(index) => &slice[..=index],
            None => &[],
        }
    }

    /// # Safety
    /// Self must be a live writable native string with exclusive access. Text
    /// must contain count readable UTF-16 units; count must be nonnegative.
    #[unchained_macros_core::bind_resolved_func(self::FString__AppendChars)]
    pub unsafe fn AppendChars(self: *mut Self, text: *const TCHAR, count: i32) {}

    /// Using direct to_string binds a reference to a string
    /// in the FString's backing buffer, which is not safe to do in a multithreaded environment.
    /// This function copies the buffer to a new string, which is safe to do in a multithreaded
    /// environment.
    ///
    /// The header (data pointer, length, capacity) is read the same way as the buffer, so an
    /// FString inside a dangling or garbage object returns an error instead of raising an access
    /// violation. A header whose length is negative, exceeds its capacity or is implausibly large
    /// is rejected before anything is allocated.
    pub fn copy_to_string(&self) -> Result<String, FStringCopyError> {
        self.copy_to_string_bounded(MAX_STRING_STORAGE_LIMIT)
    }

    /// Copy at most `max_code_units` native storage units, including a terminator.
    /// The header is copied before validating the limit or allocating the buffer.
    pub fn copy_to_string_bounded(&self, max_code_units: usize) -> Result<String, FStringCopyError> {
        #[derive(Clone, Copy)]
        #[repr(C)]
        struct Header {
            data: *const TCHAR,
            num: i32,
            max: i32,
        }

        let header = crate::Chivalry2::Engine::FMemory::try_read(self as *const Self as *const Header)
            .ok_or(FStringCopyError::MemoryReadFailed)?;
        if header.num == 0 || header.data.is_null() {
            return Err(FStringCopyError::NullOrEmptyBuffer);
        }
        if header.num < 0 || header.num > header.max || header.num as usize > MAX_STRING_STORAGE_LIMIT {
            return Err(FStringCopyError::ImplausibleHeader);
        }
        let utf16_len = header.num as usize;
        if utf16_len > max_code_units {
            return Err(FStringCopyError::LimitExceeded);
        }
        let mut utf16 = vec![0u16; utf16_len];
        Self::read_units(header.data, &mut utf16)?;
        let trimmed_utf16 = FString::trim_trailing_nuls(&utf16);
        String::from_utf16(trimmed_utf16).map_err(|_| FStringCopyError::Utf16DecodeFailed)
    }

    fn read_units(source: *const TCHAR, dest: &mut [TCHAR]) -> Result<(), FStringCopyError> {
        let byte_len = size_of_val(dest);
        let mut bytes_read = 0usize;

        unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                source.cast(),
                dest.as_mut_ptr().cast(),
                byte_len,
                Some(&mut bytes_read),
            )
        }
        .map_err(|_| FStringCopyError::MemoryReadFailed)?;

        if bytes_read != byte_len {
            return Err(FStringCopyError::PartialRead);
        }

        Ok(())
    }

    /// Copy a terminated native UTF-16 argument without an unbounded pointer scan.
    /// `max_code_units` bounds content; the following terminator is also read.
    ///
    /// # Safety
    /// `text` must identify the intended native string. Call while its storage
    /// cannot change or be freed. Readability checks do not establish ownership.
    pub unsafe fn copy_utf16_z_bounded(text: *const TCHAR, max_code_units: usize) -> Result<String, FStringCopyError> {
        if text.is_null() {
            return Err(FStringCopyError::NullOrEmptyBuffer);
        }
        let mut units = Vec::new();
        let mut buffer = [0; 128];
        let mut address = text as usize;
        let page_size = region::page::size();
        loop {
            let remaining = max_code_units - units.len();
            let page_units = (page_size - address % page_size) / size_of::<TCHAR>();
            // An unaligned unit can itself straddle the boundary; read only that unit.
            let count = buffer.len().min(remaining.saturating_add(1)).min(page_units.max(1));
            let chunk = &mut buffer[..count];
            let bytes = size_of_val(chunk);
            address.checked_add(bytes - 1).ok_or(FStringCopyError::LengthOverflow)?;
            Self::read_units(address as *const TCHAR, chunk).map_err(|_| FStringCopyError::MemoryReadFailed)?;
            if let Some(end) = chunk.iter().position(|&unit| unit == 0) {
                units.extend_from_slice(&chunk[..end]);
                return String::from_utf16(&units).map_err(|_| FStringCopyError::Utf16DecodeFailed);
            }
            if count > remaining {
                return Err(FStringCopyError::LimitExceeded);
            }
            units.extend_from_slice(chunk);
            address = address.checked_add(bytes).ok_or(FStringCopyError::LengthOverflow)?;
        }
    }

    #[unchained_macros_core::bind_resolved_func(FString__Find)]
    pub unsafe fn Find(
        self: *const Self,
        needle: *const TCHAR,
        search_case: i32,
        search_direction: i32,
        start_position: i32,
    ) -> i32 {
    }

    #[unchained_macros_core::bind_resolved_func(FString__ParseIntoArray)]
    pub unsafe fn ParseIntoArray(
        self: *const Self,
        output: *mut TArray<FString>,
        delimiter: *const TCHAR,
        cull_empty: bool,
    ) -> i32 {
    }
}

#[derive(Debug, Clone, Copy)]
pub enum FStringCopyError {
    NullOrEmptyBuffer,
    LengthOverflow,
    MemoryReadFailed,
    PartialRead,
    Utf16DecodeFailed,
    ImplausibleHeader,
    LimitExceeded,
}

impl FStringCopyError {
    pub fn as_str(self) -> &'static str {
        match self {
            FStringCopyError::NullOrEmptyBuffer => "FString had null or empty backing buffer",
            FStringCopyError::LengthOverflow => "FString backing length overflowed byte conversion",
            FStringCopyError::LimitExceeded => "Native string exceeded the caller's copy limit",
            FStringCopyError::MemoryReadFailed => "FString backing memory copy failed",
            FStringCopyError::PartialRead => "FString backing memory copy was partial",
            FStringCopyError::Utf16DecodeFailed => "FString UTF-16 decode failed",
            FStringCopyError::ImplausibleHeader => "FString header had an impossible length",
        }
    }
}

impl From<&str> for FString {
    fn from(value: &str) -> Self {
        let buffer: Vec<TCHAR> = value.encode_utf16().chain(std::iter::once(0)).collect();
        Self {
            data: TArray::from(buffer.as_slice()),
        }
    }
}

impl std::fmt::Display for FString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let slice = FString::trim_trailing_nuls(self.as_slice());
        write!(f, "{}", String::from_utf16_lossy(slice))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_utf16_copy_stops_at_last_readable_unit() {
        let page = region::page::size();
        let mut pages = region::alloc(2 * page, region::Protection::READ_WRITE).unwrap();
        unsafe {
            let boundary = pages.as_mut_ptr::<u8>().add(page).cast::<TCHAR>();
            region::protect(boundary, page, region::Protection::NONE).unwrap();
            let start = boundary.sub(3);
            start.copy_from_nonoverlapping([0xd83e, 0xdd80, 0].as_ptr(), 3);
            for limit in [2, usize::MAX] {
                assert_eq!(FString::copy_utf16_z_bounded(start, limit).unwrap(), "🦀");
            }
            assert!(matches!(
                FString::copy_utf16_z_bounded(start, 1),
                Err(FStringCopyError::LimitExceeded)
            ));
            boundary.sub(1).write(65);
            assert!(matches!(
                FString::copy_utf16_z_bounded(start, 3),
                Err(FStringCopyError::MemoryReadFailed)
            ));
        }
    }

    #[test]
    fn empty_string_needs_no_allocator_and_drops_safely() {
        let string = FString::new();
        assert!(string.is_empty());
        assert_eq!(string.len(), 0);
        assert!(string.as_ptr().is_null());
        assert!(string.as_slice().is_empty());
        assert_eq!(string.to_string(), "");
    }

    #[test]
    fn borrowed_native_storage_preserves_utf16_and_terminators() {
        #[repr(C)]
        struct Header {
            data: *const TCHAR,
            num: i32,
            max: i32,
        }
        let buffer: Vec<TCHAR> = "A🦀".encode_utf16().chain([0, 0]).collect();
        let header = Header {
            data: buffer.as_ptr(),
            num: buffer.len() as i32,
            max: buffer.len() as i32,
        };
        // Borrow engine-layout storage; its Rust fixture retains buffer ownership.
        let string = unsafe { &*(&raw const header).cast::<FString>() };
        assert_eq!(string.as_ptr(), buffer.as_ptr());
        assert_eq!(string.len(), buffer.len());
        assert_eq!(string.as_slice(), buffer);
        assert_eq!(string.to_string(), "A🦀");
        assert_eq!(string.copy_to_string().unwrap(), "A🦀");
        assert_eq!(string.copy_to_string_bounded(buffer.len()).unwrap(), "A🦀");
        assert!(matches!(
            string.copy_to_string_bounded(buffer.len() - 1),
            Err(FStringCopyError::LimitExceeded)
        ));
    }

    #[test]
    fn bounded_utf16_copy_rejects_invalid_or_unterminated_input() {
        let invalid = [0xd800, 0];
        assert!(matches!(
            unsafe { FString::copy_utf16_z_bounded(invalid.as_ptr(), 1) },
            Err(FStringCopyError::Utf16DecodeFailed)
        ));
        let unterminated = [65, 66];
        assert!(matches!(
            unsafe { FString::copy_utf16_z_bounded(unterminated.as_ptr(), 1) },
            Err(FStringCopyError::LimitExceeded)
        ));
        assert!(unsafe { FString::copy_utf16_z_bounded(std::ptr::null(), 1) }.is_err());
    }
}
