//! Native FURL parsing/building with admission-specific restrictions.
use super::limits::*;
pub use server_browser_client_sdk::playfab::{admission_ticket, trusted_backend};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::Engine::{FString, FURL};

/// Parse only the destination. Feeding raw options to FURL would erase duplicate
/// keys and allow native `?-Key` handling to modify config.
/// # Safety
/// Native engine bindings and URL config must be ready; game-thread only.
pub unsafe fn destination(raw: &str) -> Option<FURL> {
    if raw.len() > JOIN_OPTIONS_CONTENT_LIMIT || raw.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let destination = raw.split_once('?').map_or(raw, |(destination, _)| destination);
    // Portal syntax is not part of admission destinations.
    if destination.contains('#') {
        return None;
    }
    Some(unsafe { FURL::from_text(&FString::from(destination)) })
}

pub fn target(url: &FURL) -> Option<SocketAddr> {
    if url.valid == 0 {
        return None;
    }
    let protocol = url.protocol.copy_to_string_bounded(SCHEME_STORAGE_LIMIT).ok()?;
    if protocol != "unreal" {
        return None;
    }
    let host = url.host.copy_to_string_bounded(HOST_STORAGE_LIMIT).ok()?;
    let ip: IpAddr = host.parse().ok()?;
    let port = u16::try_from(url.port).ok().filter(|port| *port != 0)?;
    Some(SocketAddr::new(ip, port))
}

/// # Safety
/// Game-thread only. Account and ticket must already have passed admission policy.
pub unsafe fn signed_travel(target: SocketAddr, account: &str, ticket: &str) -> Option<String> {
    if !admission_ticket(ticket) {
        return None;
    }
    if account.is_empty() || account.len() > PLAYFAB_ID_CONTENT_LIMIT || !account.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let mut url = unsafe { FURL::from_text(&FString::from(target.to_string().as_str())) };
    if url.valid == 0 {
        return None;
    }
    // Fresh destination only: never inherit player-supplied options or map/portal.
    url.map = FString::new();
    url.portal = FString::new();
    let account = FString::from(format!("PlayFabId={}", account.to_ascii_uppercase()).as_str());
    let ticket = FString::from(format!("UnofficialTicket={ticket}").as_str());
    unsafe {
        (&mut url as *mut FURL).AddOption(account.as_ptr());
        (&mut url as *mut FURL).AddOption(ticket.as_ptr());
        url.to_native_string()
            .copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT)
            .ok()
            .filter(|url| url.len() <= JOIN_OPTIONS_CONTENT_LIMIT)
    }
}
