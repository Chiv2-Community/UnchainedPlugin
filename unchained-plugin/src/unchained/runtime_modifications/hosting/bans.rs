//! Host lifetime and admission policy for the shared ban store.
use crate::unchained::{features::ban_lists::{files, BanStore}, tools::hook_globals::cli_args};
use std::{net::{IpAddr, SocketAddr}, sync::Mutex};

static STORE: Mutex<Option<BanStore>> = Mutex::new(None);
const UNAVAILABLE: &str = "Server ban list unavailable. Please try again.";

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

pub(crate) fn check(account: &str, peer: IpAddr) -> Result<(), &'static str> {
    let store = STORE.lock().map_err(|_| UNAVAILABLE)?;
    let banned = store.as_ref().ok_or(UNAVAILABLE)?
        .is_connection_banned(account, peer, chrono::Utc::now()).map_err(|_| UNAVAILABLE)?;
    if banned { Err("You are banned from this server.") } else { Ok(()) }
}
