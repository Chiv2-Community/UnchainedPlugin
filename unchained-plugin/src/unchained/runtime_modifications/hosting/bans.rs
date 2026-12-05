//! Host lifetime and admission policy for the shared ban store.
use crate::unchained::{features::ban_lists::{files, BanStore}, tools::hook_globals::cli_args};
use std::{net::{IpAddr, SocketAddr}, sync::Mutex};
use unchained_sdk::Chivalry2::Engine::{UIpConnection, UObjectType, UPlayer};

static STORE: Mutex<Option<BanStore>> = Mutex::new(None);
const UNAVAILABLE: &str = "Server ban list unavailable. Please try again.";

#[cfg(feature = "server_registration")]
pub(super) fn with_store<T>(action: impl FnOnce(&BanStore) -> Result<T, String>) -> Result<T, String> {
    let store = STORE.lock().map_err(|_| UNAVAILABLE)?;
    action(store.as_ref().ok_or(UNAVAILABLE)?)
}

pub(crate) fn start() -> Result<(), String> {
    let args = cli_args();
    let directory = files::directory(args.ban_list_folder.as_deref()).ok_or("Missing ban-list directory")?;
    let store = BanStore::start(directory, args.saved_dir_suffix.as_deref().unwrap_or("Unchained"))?;
    *STORE.lock().map_err(|_| UNAVAILABLE)? = Some(store);
    Ok(())
}

pub(crate) fn shutdown() {
    let store = STORE.lock().unwrap_or_else(|err| err.into_inner()).take();
    drop(store);
}

pub(crate) fn peer_ip(address: &str) -> Option<IpAddr> {
    address.parse::<IpAddr>().ok()
        .or_else(|| address.parse::<SocketAddr>().ok().map(|addr| addr.ip()))
        .map(|ip| ip.to_canonical())
}

pub(crate) unsafe fn connection_ip(player: *mut UPlayer) -> Option<IpAddr> {
    let connection = unsafe { UIpConnection::from_ptr(player) }?;
    peer_ip(&unsafe { connection.remote_addr.as_ref()?.to_native_string(false) })
}

pub(crate) fn check(account: Option<&str>, peer: Option<IpAddr>) -> Result<(), &'static str> {
    let peer = peer.ok_or("Missing network peer address")?;
    let store = STORE.lock().map_err(|_| UNAVAILABLE)?;
    let store = store.as_ref().ok_or(UNAVAILABLE)?;
    let now = chrono::Utc::now();
    let banned = match account {
        Some(verified) => store.is_connection_banned(verified, peer, now),
        None => store.is_ip_banned(peer, now),
    }.map_err(|_| UNAVAILABLE)?;
    if banned { Err("You are banned from this server.") } else { Ok(()) }
}
