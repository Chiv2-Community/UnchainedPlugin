//! Native request/travel bounds. Storage limits include the UTF-16 terminator.

/// Applied independently to UTF-8 bytes and UTF-16 content units.
pub const JOIN_OPTIONS_CONTENT_LIMIT: usize = 16 * 1024;
pub const JOIN_OPTIONS_STORAGE_LIMIT: usize = JOIN_OPTIONS_CONTENT_LIMIT + 1;
pub const JOIN_OPTION_COUNT_LIMIT: usize = 128;
pub const MATCHMAKE_BODY_STORAGE_LIMIT: usize = 64 * 1024;

#[cfg(feature = "server_registration")]
pub const PLAYFAB_ID_CONTENT_LIMIT: usize = 64;
#[cfg(feature = "server_registration")]
pub const PLAYFAB_ID_STORAGE_LIMIT: usize = PLAYFAB_ID_CONTENT_LIMIT + 1;
#[cfg(feature = "server_registration")]
pub const HOST_STORAGE_LIMIT: usize = 256;
#[cfg(feature = "server_registration")]
pub const SCHEME_STORAGE_LIMIT: usize = 32;
