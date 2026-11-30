//! URLs used by the game's native HTTP transport.

pub(crate) fn tbio_base_url(base_url: &str) -> String {
    format!("{}/api/tbio", base_url.trim_end_matches('/'))
}

pub(crate) fn playfab_matchmake_url(base_url: &str) -> String {
    format!("{}/api/playfab/Client/Matchmake", base_url.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    #[test]
    fn matchmaking_forwards_only_registration_id() {
        let id = "18e532b1-6733-4b5a-9ffb-1cd7838bc7e4";
        let input = serde_json::json!({"LobbyId":id,"Ticket":"private","CustomTags":{"nested":"secret"}});
        assert_eq!(super::matchmake_body(&input.to_string()), Some(format!("{{\"LobbyId\":\"{id}\"}}")));
        assert!(super::matchmake_body("{\"LobbyId\":\"private\"}").is_none());
    }
    #[test_case::test_case("https://example.test", "https://example.test"; "root")]
    #[test_case::test_case("https://example.test/", "https://example.test"; "trailing_slash")]
    #[test_case::test_case("https://example.test/browser///", "https://example.test/browser"; "deployment_prefix")]
    fn native_compatibility_urls(base: &str, prefix: &str) {
        assert_eq!(super::tbio_base_url(base), format!("{prefix}/api/tbio"));
        assert_eq!(
            super::playfab_matchmake_url(base),
            format!("{prefix}/api/playfab/Client/Matchmake")
        );
    }
}

pub(crate) fn matchmake_body(raw: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(raw).ok()?;
    let id = json.get("LobbyId")?.as_str()?;
    if id.len() != 36 || !id.bytes().enumerate().all(|(i,b)| {
        if matches!(i, 8|13|18|23) { b == b'-' } else { b.is_ascii_hexdigit() }
    }) { return None; }
    Some(serde_json::json!({"LobbyId":id}).to_string())
}
