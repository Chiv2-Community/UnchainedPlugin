//! Read and normalize network peer addresses.
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::Engine::{FString, UIpConnection, UObjectType, UPlayer};

/// # Safety
/// A non-null address must point to the live PreLogin address string.
pub(crate) unsafe fn prelogin_ip(address: *const FString) -> Option<IpAddr> {
    let address = unsafe { address.as_ref() }?.copy_to_string_bounded(128).ok()?;
    parse_ip(&address)
}

/// Read the native address as displayed, without the port or normalization.
///
/// # Safety
/// A non-null player must point to a live native player object on the game thread.
pub(crate) unsafe fn connection_address(player: *mut UPlayer) -> Option<String> {
    let connection = unsafe { UIpConnection::from_ptr(player) }?;
    Some(unsafe { connection.remote_addr.as_ref()?.to_native_string(false) })
}

/// # Safety
/// A non-null player must point to a live native player object on the game thread.
#[cfg(feature = "server_registration")]
pub(crate) unsafe fn connection_ip(player: *mut UPlayer) -> Option<IpAddr> {
    parse_ip(&unsafe { connection_address(player) }?)
}

fn parse_ip(address: &str) -> Option<IpAddr> {
    address
        .parse::<IpAddr>()
        .ok()
        .or_else(|| address.parse::<SocketAddr>().ok().map(|addr| addr.ip()))
        .map(|ip| ip.to_canonical())
}

#[cfg(test)]
mod tests {
    use super::parse_ip;
    use test_case::test_case;

    #[test_case("192.0.2.1", Some("192.0.2.1"); "bare IPv4")]
    #[test_case("192.0.2.1:7777", Some("192.0.2.1"); "IPv4 with port")]
    #[test_case("[2001:db8::1]:7777", Some("2001:db8::1"); "IPv6 with port")]
    #[test_case("::ffff:192.0.2.1", Some("192.0.2.1"); "mapped IPv4")]
    #[test_case("invalid", None; "invalid address")]
    fn parses_peer_ip(address: &str, expected: Option<&str>) {
        assert_eq!(parse_ip(address), expected.map(|ip| ip.parse().unwrap()));
    }
}
