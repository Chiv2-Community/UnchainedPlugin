//! Key native session bans by verified PlayFab identity, not network identity.
use crate::unchained::tools::hook_globals::cli_args;
use unchained_macros_core::{register_patch, Patch};
use unchained_sdk::Chivalry2::TBL::{
    ATBLGameMode,
    TBLGameMode::{
        ATBLGameMode__SessionBanIdentity, ATBLGameMode__SessionBanReferenceController,
        ATBLGameMode__SessionBanReplicationBytes,
    },
};

// Copy PlayFabOSSUniqueId (+0x5c8), including its shared reference and replication
// bytes, instead of base UniqueId (+0x288). Native expiry, timers, removal and
// clear operations then keep using one consistent typed ID. No player ID changes.
#[register_patch(ATBLGameMode__SessionBanIdentity, || cli_args().validated_player_identity)]
static SESSION_BAN_PLAYFAB_ID: Patch = Patch::bytes(3, &0x5d0u32.to_le_bytes());
#[register_patch(ATBLGameMode__SessionBanReferenceController, || cli_args().validated_player_identity)]
static SESSION_BAN_PLAYFAB_REFERENCE: Patch = Patch::bytes(3, &0x5d8u32.to_le_bytes());
#[register_patch(ATBLGameMode__SessionBanReplicationBytes, || cli_args().validated_player_identity)]
static SESSION_BAN_PLAYFAB_BYTES: Patch = Patch::bytes(3, &0x5e0u32.to_le_bytes());

/// Read native storage only on the game thread with a live game mode.
/// The caller supplies a cryptographically verified PlayFab ID.
pub(crate) unsafe fn is_banned(mode: *const ATBLGameMode, playfab: &str) -> Option<bool> {
    let mode = unsafe { mode.as_ref() }?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
    let ticks = i64::try_from(now.as_nanos() / 100).ok()?.checked_add(621_355_968_000_000_000)?;
    Some(mode.session_banned_players.as_slice().iter().any(|ban| {
        ban.expires_at > ticks && unsafe { ban.unique_id.to_native_string() }.as_deref() == Some(playfab)
    }))
}
