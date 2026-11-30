//! Host executable discovery for native binding and patch initialization.

use std::sync::LazyLock;

pub(crate) static BASE_ADDR: LazyLock<usize> = LazyLock::new(|| unsafe {
    windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
        .expect("Failed to get module handle")
        .0 as usize
});

/// The same executable and resolved offsets are used at both engine phases.
pub(crate) static SCAN_CONTEXT: std::sync::OnceLock<unchained_macros_patternsleuth::ScanContext> = std::sync::OnceLock::new();
