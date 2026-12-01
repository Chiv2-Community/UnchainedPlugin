//! Credential-free browser URL and proof parsing; never authenticates claims.
pub use admission_sdk::playfab::{admission_ticket, trusted_backend};
use std::net::{IpAddr, SocketAddr};

pub const OPTIONS_BUDGET: usize = 16 * 1024;

pub fn claimed_account(url: &str) -> Option<&str> {
    target(url)?;
    url.split('?').skip(1).find_map(|part| {
        let (key, value) = part.split_once('=')?;
        key.eq_ignore_ascii_case("PlayFabId").then_some(value)
    })
}

/// Literal-IP console destinations; omitted ports use Unreal's game default.
pub fn direct_target(url: &str) -> Option<SocketAddr> {
    if url.len() > OPTIONS_BUDGET || url.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let address = url.split('?').next()?;
    let target = address.parse::<SocketAddr>().ok().or_else(|| {
        address
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .ok()
            .map(|ip| SocketAddr::new(ip, 7777))
    })?;
    (target.port() != 0).then_some(target)
}

pub fn is_direct_address(url: &str) -> bool {
    let address = url.split('?').next().unwrap_or_default();
    address.parse::<SocketAddr>().is_ok() || address.trim_matches(['[', ']']).parse::<IpAddr>().is_ok()
}

pub fn with_local_account(url: &str, account: &str) -> Option<String> {
    let address = direct_target(url)?;
    if account.is_empty() || account.len() > 64 || !account.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!("{address}?PlayFabId={}", account.to_ascii_uppercase()))
}

pub fn target(url: &str) -> Option<SocketAddr> {
    if url.len() > OPTIONS_BUDGET || url.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let (address, options) = url.split_once('?')?;
    let mut ids = options.split('?').filter_map(|part| {
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        key.eq_ignore_ascii_case("PlayFabId").then_some(value)
    });
    let id = ids.next()?;
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) || ids.next().is_some() {
        return None;
    }
    let address: SocketAddr = address.parse().ok()?;
    (address.port() != 0).then_some(address)
}

pub fn replace_ticket(url: &str, ticket: &str) -> Option<String> {
    let address = target(url)?;
    if !admission_ticket(ticket) {
        return None;
    }
    let mut result = format!("{address}?PlayFabId={}", claimed_account(url)?.to_ascii_uppercase());
    result.push_str("?UnofficialTicket=");
    result.push_str(ticket);
    (result.len() <= OPTIONS_BUDGET).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trust_is_explicit_and_never_forwards_to_insecure_remote_endpoints() {
        assert_eq!(
            trusted_backend("https://browser.example/").as_deref(),
            Some("https://browser.example")
        );
        assert!(trusted_backend("http://127.0.0.1:1234").is_some());
        assert!(trusted_backend("http://[::1]:1234").is_some());
        for url in [
            "http://browser.example",
            "http://localhost",
            "https://user:pass@browser.example",
            "https://browser.example/?token=x",
            "https://browser.example/#x",
        ] {
            assert!(trusted_backend(url).is_none());
        }
    }
    #[test]
    fn urls_are_bounded_and_account_is_unambiguous() {
        assert_eq!(claimed_account("127.0.0.1:7777?playfabid=ABC"), Some("ABC"));
        for options in [
            "?PlayFabId=ABC?playfabid=ABC",
            "?PlayFabId=ABC?PLAYFABID",
            "?PlayFabId=",
            "?PlayFabId=nothex",
            "?PlayFabId=ABC\n",
        ] {
            assert!(target(&format!("127.0.0.1:7777{options}")).is_none());
        }
        assert!(target("127.0.0.1:0?PlayFabId=ABC").is_none());
        assert!(target(&format!("127.0.0.1:7777?PlayFabId=ABC?{}", "x".repeat(OPTIONS_BUDGET))).is_none());
    }
    #[test]
    fn direct_open_uses_the_local_account_and_discards_supplied_secrets() {
        assert_eq!(direct_target("127.0.0.1"), Some("127.0.0.1:7777".parse().unwrap()));
        assert_eq!(direct_target("[::1]:7780"), Some("[::1]:7780".parse().unwrap()));
        assert_eq!(direct_target("::1"), Some("[::1]:7777".parse().unwrap()));
        for raw in ["Frontend", "/Game/Maps/Courtyard", "127.0.0.1:0", "127.0.0.1\n"] {
            assert!(direct_target(raw).is_none());
        }
        assert_eq!(
            with_local_account("127.0.0.1:7780?UnofficialTicket=old?Name=private", "abc").as_deref(),
            Some("127.0.0.1:7780?PlayFabId=ABC")
        );
        assert!(with_local_account("127.0.0.1", "nothex").is_none());
    }
    #[test]
    fn direct_address_detection_distinguishes_network_travel_from_local_maps() {
        for url in ["127.0.0.1", "127.0.0.1:7777?Name=player", "::1", "[::1]", "[::1]:7780"] {
            assert!(is_direct_address(url), "{url}");
        }
        for url in [
            "",
            "Frontend",
            "/Game/Maps/Courtyard",
            "server.example:7777",
            "127.0.0.1:invalid",
        ] {
            assert!(!is_direct_address(url), "{url}");
        }
        // Invalid direct destinations must still enter the signed path and fail
        // validation there, rather than falling through to unsigned native travel.
        assert!(is_direct_address("127.0.0.1:0"));
        assert!(direct_target("127.0.0.1:0").is_none());
    }
    #[test]
    fn replacement_removes_every_old_ticket_without_accepting_opaque_grants() {
        let url = "127.0.0.1:7777?PlayFabId=ABC?UnofficialTicket=old?UNOFFICIALTICKET=other?Name=player";
        assert_eq!(
            replace_ticket(url, "h.p.s").as_deref(),
            Some("127.0.0.1:7777?PlayFabId=ABC?UnofficialTicket=h.p.s")
        );
        assert!(replace_ticket(url, "ucj1.server.ticket").is_none());
        assert!(replace_ticket(url, "a..b").is_none());
        let full = format!("127.0.0.1:7777?PlayFabId=ABC?{}", "x".repeat(OPTIONS_BUDGET - 30));
        assert!(replace_ticket(&full, &format!("h.{}.s", "x".repeat(OPTIONS_BUDGET - 4))).is_none());
    }
}
