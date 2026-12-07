//! Host lifetime and admission policy for the shared ban store.
use super::ban_lists::{self, BanStore};
use crate::unchained::tools::hook_globals::cli_args;
use std::{net::IpAddr, sync::Mutex};

static STORE: Mutex<Option<BanStore>> = Mutex::new(None);
const UNAVAILABLE: &str = "Server ban list unavailable. Please try again.";

#[cfg(any(feature = "server_registration", feature = "cli_commands"))]
pub(crate) fn with_store<T>(action: impl FnOnce(&BanStore) -> Result<T, String>) -> Result<T, String> {
    let store = STORE.lock().map_err(|_| UNAVAILABLE)?;
    action(store.as_ref().ok_or(UNAVAILABLE)?)
}

pub(crate) fn start() -> Result<(), String> {
    let args = cli_args();
    let path = args
        .ban_list_file
        .clone()
        .or_else(|| {
            crate::unchained::saved_dir::for_profile(args.saved_dir_suffix.as_deref())
                .map(|saved| saved.join("unchained").join("hosting").join(ban_lists::NAME))
        })
        .ok_or("Cannot resolve the game save profile for the ban list")?;
    let store = ban_lists::open(
        path,
        std::time::Duration::from_secs(args.ban_list_check_interval_secs.get().into()),
    )?;
    *STORE.lock().map_err(|_| UNAVAILABLE)? = Some(store);
    Ok(())
}

pub(crate) fn shutdown() {
    let store = STORE.lock().unwrap_or_else(|err| err.into_inner()).take();
    drop(store);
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
    let store = STORE.lock().map_err(|_| UNAVAILABLE)?;
    let store = store.as_ref().ok_or(UNAVAILABLE)?;
    ban_lists::denial_message(store, account, peer, chrono::Utc::now())
        .map_err(|_| UNAVAILABLE)?
        .map_or(Ok(()), Err)
}
