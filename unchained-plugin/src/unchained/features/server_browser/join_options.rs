//! Admission policy over fields returned by UE's named-option lookups.
use super::limits::{JOIN_OPTIONS_CONTENT_LIMIT, PLAYFAB_ID_CONTENT_LIMIT};
use server_browser_client_sdk::{
    admission::AdmissionError, admission_lease::AdmissionLease, models::GameAdmissionClaims,
};

pub fn within_budget(raw: &str) -> bool {
    raw.len() <= JOIN_OPTIONS_CONTENT_LIMIT && !raw.bytes().any(|byte| byte.is_ascii_control())
}

pub fn account(id: &str) -> Option<&str> {
    (!id.is_empty() && id.len() <= PLAYFAB_ID_CONTENT_LIMIT && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

pub fn verify(state: &AdmissionLease, account: &str, token: &str) -> Result<GameAdmissionClaims, AdmissionError> {
    require_account(state.verify(token)?, account)
}

/// A login attempt consumes its admission even if a later identity/native check fails.
pub fn consume(state: &AdmissionLease, account: &str, token: &str) -> Result<GameAdmissionClaims, AdmissionError> {
    require_account(state.consume(token)?, account)
}

fn require_account(claims: GameAdmissionClaims, account: &str) -> Result<GameAdmissionClaims, AdmissionError> {
    if claims.sub != account {
        return Err(AdmissionError::Rejected);
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn admission_input_is_bounded_before_native_parsing() {
        assert!(within_budget(&"a".repeat(JOIN_OPTIONS_CONTENT_LIMIT)));
        assert!(!within_budget(&"a".repeat(JOIN_OPTIONS_CONTENT_LIMIT + 1)));
        assert!(!within_budget("?PlayFabId=ABC\n"));
    }
    #[test]
    fn client_account_is_nonempty_hex_and_bounded() {
        assert_eq!(account("ABC"), Some("ABC"));
        for invalid in ["", "nothex", &"a".repeat(PLAYFAB_ID_CONTENT_LIMIT + 1)] {
            assert!(account(invalid).is_none());
        }
    }
}
