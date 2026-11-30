//! Structural checks only. A parsed account and ticket still require verification.
use std::net::SocketAddr;

const OPTIONS_BUDGET: usize = 16 * 1024;

fn single<'a>(options: &'a str, key: &str) -> Option<&'a str> {
    let mut values = options.split('?').filter_map(|part| {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        name.eq_ignore_ascii_case(key).then_some(value)
    });
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn account(options: &str) -> Option<&str> {
    let id = single(options, "PlayFabId")?;
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

pub(crate) fn target(url: &str) -> Option<(SocketAddr, &str)> {
    if url.len() > OPTIONS_BUDGET {
        return None;
    }
    let (address, options) = url.split_once('?')?;
    let address: SocketAddr = address.parse().ok()?;
    if address.port() == 0 {
        return None;
    }
    Some((address, account(options)?))
}

pub(crate) fn admission(options: &str) -> Option<(&str, &str)> {
    if options.len() > OPTIONS_BUDGET {
        return None;
    }
    let account = account(options)?;
    let ticket = single(options, "UnofficialTicket")?;
    let mut parts = ticket.split('.');
    for _ in 0..3 {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) {
            return None;
        }
    }
    // The old opaque envelope can also have exactly three base64url-shaped parts.
    (parts.next().is_none() && !ticket.starts_with("ucj1.")).then_some((account, ticket))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_bounded_unambiguous_inputs() {
        let options = "?PlayFabId=abc123?UnofficialTicket=h.p.s";
        assert_eq!(
            target(&format!("[::1]:7777{options}")),
            Some(("[::1]:7777".parse().unwrap(), "abc123"))
        );
        assert_eq!(admission(options), Some(("abc123", "h.p.s")));
        assert!(target(&format!("[::1]:0{options}")).is_none());
        let mut full = format!("{options}?Padding=");
        full.push_str(&"x".repeat(OPTIONS_BUDGET - full.len()));
        assert!(admission(&full).is_some());
        full.push('x');
        assert!(admission(&full).is_none());
    }

    #[test]
    fn rejects_ambiguous_and_unsupported_inputs() {
        let options = "?PlayFabId=abc?UnofficialTicket=h.p.s";
        for extra in [
            "?playfabid=abc",
            "?PlayFabId",
            "?UNOFFICIALTICKET",
            "?UnofficialTicket=h.p.s",
        ] {
            assert!(admission(&format!("{options}{extra}")).is_none());
        }
        for ticket in ["", "ucj1.server.token", "a.b", "a.b.c.d", "a..c", "a.b.c="] {
            assert!(admission(&format!("PlayFabId=abc?UnofficialTicket={ticket}")).is_none());
        }
        for id in ["", "nonhex", &"a".repeat(65)] {
            assert!(target(&format!("127.0.0.1:7777?PlayFabId={id}")).is_none());
        }
    }
}
