//! Native source: <https://github.com/Chiv2-Community/ArgonSDK/blob/main/Source/TBL/Public/SessionBannedPlayer.h>.
use crate::Chivalry2::Engine::FUniqueNetIdRepl;

/// Fields recovered from session-ban construction and PreLogin traversal.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct FSessionBannedPlayer {
    pub unique_id: FUniqueNetIdRepl,
    /// FDateTime UTC ticks (100 ns since 0001-01-01).
    pub expires_at: i64,
}

impl std::fmt::Debug for FSessionBannedPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FSessionBannedPlayer")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}
