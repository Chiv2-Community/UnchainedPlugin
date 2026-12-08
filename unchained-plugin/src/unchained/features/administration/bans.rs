//! Host lifetime and admission policy for the shared ban manager.
use super::ban_manager::{self, BanManager};
use crate::unchained::tools::hook_globals::cli_args;
use std::{net::IpAddr, sync::Mutex};

static MANAGER: Mutex<Option<BanManager>> = Mutex::new(None);
const UNAVAILABLE: &str = "Server ban list unavailable. Please try again.";

pub(crate) fn with_manager<T>(action: impl FnOnce(&BanManager) -> Result<T, String>) -> Result<T, String> {
    let manager = MANAGER.lock().map_err(|_| UNAVAILABLE)?;
    action(manager.as_ref().ok_or(UNAVAILABLE)?)
}

pub(crate) fn start() -> Result<(), String> {
    let args = cli_args();
    let path = args
        .ban_list_file
        .clone()
        .or_else(|| {
            crate::unchained::saved_dir::for_profile(args.saved_dir_suffix.as_deref())
                .map(|saved| saved.join("unchained").join("hosting").join(ban_manager::NAME))
        })
        .ok_or("Cannot resolve the game save profile for the ban list")?;
    let manager = BanManager::open(
        path,
        std::time::Duration::from_secs(args.ban_list_check_interval_secs.get().into()),
    )?;
    *MANAGER.lock().map_err(|_| UNAVAILABLE)? = Some(manager);
    Ok(())
}

pub(crate) fn shutdown() {
    let manager = MANAGER.lock().unwrap_or_else(|err| err.into_inner()).take();
    drop(manager);
}

pub(crate) fn check_peer(peer: Option<IpAddr>) -> Result<(), String> {
    check(None, peer)
}

#[cfg(feature = "server_registration")]
pub(crate) fn check_verified(
    account: &crate::unchained::features::auth::server::VerifiedAccount,
    peer: Option<IpAddr>,
) -> Result<(), String> {
    check(Some(account.as_str()), peer)
}

fn check(account: Option<&str>, peer: Option<IpAddr>) -> Result<(), String> {
    let peer = peer.ok_or("Missing network peer address")?;
    with_manager(|manager| {
        manager
            .denial_message(account, peer, chrono::Utc::now())
            .map_err(|_| UNAVAILABLE)?
            .map_or(Ok(()), Err)
    })
}
