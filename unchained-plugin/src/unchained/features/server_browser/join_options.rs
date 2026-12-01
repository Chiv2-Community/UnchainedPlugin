//! Admission policy over engine-parsed option pairs; no Unreal syntax parser.
use super::limits::{JOIN_OPTIONS_CONTENT_LIMIT, PLAYFAB_ID_CONTENT_LIMIT};

pub fn within_budget(raw: &str) -> bool {
    raw.len() <= JOIN_OPTIONS_CONTENT_LIMIT && !raw.bytes().any(|byte| byte.is_ascii_control())
}

pub fn unique<'a>(pairs: &'a [(String, String)], key: &str) -> Result<Option<&'a str>, ()> {
    let mut matches = pairs.iter().filter(|(name, _)| name.eq_ignore_ascii_case(key));
    let first = matches.next().map(|(_, value)| value.as_str());
    if matches.next().is_some() {
        return Err(());
    }
    Ok(first)
}

pub fn account(pairs: &[(String, String)]) -> Option<&str> {
    let id = unique(pairs, "PlayFabId").ok()??;
    (!id.is_empty() && id.len() <= PLAYFAB_ID_CONTENT_LIMIT && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

pub fn verify(
    state: &server_browser_client_sdk::admission_lease::AdmissionLease,
    pairs: &[(String, String)],
) -> Result<server_browser_client_sdk::models::GameAdmissionClaims, server_browser_client_sdk::admission::AdmissionError>
{
    use server_browser_client_sdk::admission::AdmissionError;
    let account = account(pairs).ok_or(AdmissionError::Rejected)?;
    let token = unique(pairs, "UnofficialTicket")
        .ok()
        .flatten()
        .ok_or(AdmissionError::Rejected)?;
    let claims = state.verify(token)?;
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
    fn sensitive_fields_must_be_unambiguous_and_account_shaped() {
        let pairs = vec![
            ("playfabid".into(), "ABC".into()),
            ("UnofficialTicket".into(), "h.p.s".into()),
        ];
        assert_eq!(account(&pairs), Some("ABC"));
        let mut duplicate = pairs.clone();
        duplicate.push(("PLAYFABID".into(), String::new()));
        assert!(account(&duplicate).is_none());
        for invalid in ["", "nothex", &"a".repeat(PLAYFAB_ID_CONTENT_LIMIT + 1)] {
            assert!(account(&[("PlayFabId".into(), invalid.into())]).is_none());
        }
        let duplicate = vec![
            ("UnofficialTicket".into(), "a".into()),
            ("unofficialticket".into(), "b".into()),
        ];
        assert!(unique(&duplicate, "UnofficialTicket").is_err());
    }
}
