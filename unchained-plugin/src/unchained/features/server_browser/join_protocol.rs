//! Credential-free browser URL and proof parsing; never authenticates claims.
use sha2::{Digest, Sha256};
use std::net::{IpAddr, SocketAddr};

pub const PROOF_KEY: &str = "UnchainedJoin_v1";
pub const OPTIONS_BUDGET: usize = 16 * 1024;

pub fn trusted_backend(browser: &str) -> Option<String> {
    let url = reqwest::Url::parse(browser).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let loopback = url
        .host_str()?
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .ok()
        .is_some_and(|ip| ip.is_loopback());
    (url.scheme() == "https" || (url.scheme() == "http" && loopback))
        .then(|| url.as_str().trim_end_matches('/').to_owned())
}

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
        address.trim_matches(['[', ']']).parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, 7777))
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

pub fn proof_value(audience: &str, server: &str, playfab: &str, challenge: &str, commitment: &str) -> Option<String> {
    if trusted_backend(audience).as_deref() != Some(audience)
        || server.is_empty()
        || server.len() > 128
        || !server.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        || challenge.len() != 43
        || !challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        || playfab.is_empty()
        || playfab.len() > 64
        || !playfab.bytes().all(|b| b.is_ascii_hexdigit())
        || commitment.len() != 64
        || !commitment
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let id = playfab.to_ascii_uppercase();
    let material = [
        "unchained-playfab-proof-v1",
        audience,
        server,
        &id,
        challenge,
        commitment,
    ]
    .join("\0");
    Some(format!("uc-proof-v1:{:x}", Sha256::digest(material.as_bytes())))
}

pub fn admission_ticket(value: &str) -> bool {
    if value.len() > OPTIONS_BUDGET || value.starts_with("ucj1.") {
        return false;
    }
    let mut parts = value.split('.');
    (0..3).all(|_| {
        parts.next().is_some_and(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
    }) && parts.next().is_none()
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
        assert_eq!(with_local_account("127.0.0.1:7780?UnofficialTicket=old?Name=private", "abc").as_deref(),
            Some("127.0.0.1:7780?PlayFabId=ABC"));
        assert!(with_local_account("127.0.0.1", "nothex").is_none());
    }
    #[test]
    fn direct_address_detection_distinguishes_network_travel_from_local_maps() {
        for url in ["127.0.0.1", "127.0.0.1:7777?Name=player", "::1", "[::1]", "[::1]:7780"] {
            assert!(is_direct_address(url), "{url}");
        }
        for url in ["", "Frontend", "/Game/Maps/Courtyard", "server.example:7777", "127.0.0.1:invalid"] {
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
        assert!(replace_ticket(&full, &format!("h.{}.s", "x".repeat(OPTIONS_BUDGET-4))).is_none());
    }
    #[test]
    fn proof_commitment_binds_origin_server_account_and_challenge() {
        assert_eq!(PROOF_KEY, "UnchainedJoin_v1");
        assert_eq!(
            proof_value("https://browser.example", "server-1", "abc123", &"c".repeat(43), &"d".repeat(64)).unwrap(),
            "uc-proof-v1:6205faeb8b646982ebe2fbc7aaa3c6e34d7ed72f03222965824407f5342557d8"
        );
        let proof = |origin: &str, server: &str, id: &str, challenge: &str| {
            proof_value(origin, server, id, challenge, &"b".repeat(64))
        };
        let first = proof("https://browser.example", "server", "ABC", &"c".repeat(43)).unwrap();
        assert_eq!(
            first,
            proof("https://browser.example", "server", "abc", &"c".repeat(43)).unwrap()
        );
        assert_ne!(
            first,
            proof("https://other.example", "server", "ABC", &"c".repeat(43)).unwrap()
        );
        assert_ne!(
            first,
            proof("https://browser.example", "other", "ABC", &"c".repeat(43)).unwrap()
        );
        assert_ne!(
            first,
            proof("https://browser.example", "server", "DEF", &"c".repeat(43)).unwrap()
        );
        assert_ne!(
            first,
            proof("https://browser.example", "server", "ABC", &"d".repeat(43)).unwrap()
        );
    }
}
