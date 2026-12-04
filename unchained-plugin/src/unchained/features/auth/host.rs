//! Synchronous admission policy over the current SDK lease.
use super::JoinRequest;
use crate::unchained::features::server_browser::AUTH_UNAVAILABLE;
use server_browser_client_sdk::{
    admission::AdmissionError, admission_lease::AdmissionLease, playfab::admission_ticket,
};

const UPDATE_PLUGIN: &str =
    "Server requires the latest security patches from the Unchained plugin. Update the plugin via the launcher.";
const ACCOUNT_MISMATCH: &str = "PlayfabID Spoofing attempt detected.";

pub(crate) enum AdmissionCheck {
    Verify,
    Consume,
}

pub(crate) struct VerifiedAccount(String);

impl VerifiedAccount {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// A login attempt consumes admission even if a later native check fails.
/// # Safety
/// Native URL bindings and configuration must be ready; game-thread only.
pub(crate) unsafe fn check(
    options: &str,
    lease: &AdmissionLease,
    phase: AdmissionCheck,
) -> Result<VerifiedAccount, &'static str> {
    let request = unsafe { JoinRequest::parse(options) }.ok_or(UPDATE_PLUGIN)?;
    let account = unsafe { request.playfab_id() }.map_err(rejection)?;
    let token = unsafe { request.ticket() }.map_err(rejection)?;
    let (account, token) = match (account.as_deref(), token.as_deref()) {
        (None, None) => return Err(UPDATE_PLUGIN),
        (None, _) => return Err("Join request contained no playfab ID."),
        (_, None) => return Err("Join request contained no token."),
        (Some(account), Some(token)) if admission_ticket(token) => (account, token),
        _ => return Err(UPDATE_PLUGIN),
    };
    let claims = match phase {
        AdmissionCheck::Verify => lease.verify(token),
        AdmissionCheck::Consume => lease.consume(token),
    }
    .map_err(rejection)?;
    require_account(claims.sub, account)
}

fn require_account(subject: String, account: &str) -> Result<VerifiedAccount, &'static str> {
    if subject == account {
        Ok(VerifiedAccount(subject))
    } else {
        Err(ACCOUNT_MISMATCH)
    }
}

fn rejection(error: AdmissionError) -> &'static str {
    match error {
        AdmissionError::Expired => "Join request failed due to expired token. Try again.",
        AdmissionError::InvalidSignature => "Join request failed due to invalid token signature mismatch.",
        AdmissionError::AudienceMismatch => "Join request aud mismatch.",
        AdmissionError::Configuration | AdmissionError::Capacity | AdmissionError::KeysUnavailable => AUTH_UNAVAILABLE,
        AdmissionError::Replay => "Join token already used. Try again.",
        AdmissionError::Rejected => UPDATE_PLUGIN,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_subject_must_match_requested_account() {
        assert_eq!(require_account("ABC".into(), "DEF").err(), Some(ACCOUNT_MISMATCH));
        assert_eq!(require_account("ABC".into(), "").err(), Some(ACCOUNT_MISMATCH));
        assert_eq!(require_account("ABC".into(), "ABC").unwrap().as_str(), "ABC");
    }
}
