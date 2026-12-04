//! PlayFab ticket acquisition and host admission policy.
pub(crate) mod client;
pub(crate) mod identity;
pub(crate) mod keys;
mod playfab;
pub(crate) mod server;

pub(crate) use playfab::Playfab;

pub(crate) fn valid_account(id: &str) -> bool {
    use crate::unchained::features::server_browser::limits::PLAYFAB_ID_CONTENT_LIMIT;
    !id.is_empty() && id.len() <= PLAYFAB_ID_CONTENT_LIMIT && id.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
#[test]
fn account_is_nonempty_hex_and_bounded() {
    assert!(valid_account("ABC"));
    assert!(!valid_account(""));
    assert!(!valid_account("nothex"));
    assert!(!valid_account(&"a".repeat(
        crate::unchained::features::server_browser::limits::PLAYFAB_ID_CONTENT_LIMIT + 1
    )));
}
