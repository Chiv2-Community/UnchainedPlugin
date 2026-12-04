//! Native URL transport and admission fields.
use crate::unchained::{features::server_browser::limits::*, tools::hook_globals::globals};
use server_browser_client_sdk::{
    admission::AdmissionError, admission_lease::AdmissionLease, models::GameAdmissionClaims, playfab::admission_ticket,
};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::Engine::{ETravelType, FString, FURL, TCHAR};

pub(crate) const UPDATE_PLUGIN: &str =
    "Server requires the latest security patches from the Unchained plugin. Update the plugin via the launcher.";
const ACCOUNT_MISMATCH: &str = "PlayfabID Spoofing attempt detected.";

fn rejection(error: AdmissionError) -> &'static str {
    match error {
        AdmissionError::Expired => "Join request failed due to expired token. Try again.",
        AdmissionError::InvalidSignature => "Join request failed due to invalid token signature mismatch.",
        AdmissionError::AudienceMismatch => "Join request aud mismatch.",
        AdmissionError::Configuration | AdmissionError::Capacity | AdmissionError::KeysUnavailable => {
            crate::unchained::features::server_browser::AUTH_UNAVAILABLE
        }
        AdmissionError::Replay => "Join token already used. Try again.",
        AdmissionError::Rejected => UPDATE_PLUGIN,
    }
}

pub(crate) struct JoinRequest {
    furl: FURL,
}

impl JoinRequest {
    /// Select native travel only for the current session's ticket and destination.
    /// # Safety
    /// Native URL and PlayFab bindings must be initialized; game-thread only.
    pub(crate) unsafe fn matches_native_session(&self) -> bool {
        use super::session::game_session_ticket;

        let Some(target) = self.target() else { return false };
        let Ok(Some(ticket)) = (unsafe { self.ticket() }) else {
            return false;
        };
        admission_ticket(&ticket)
            && unsafe { game_session_ticket() }.is_some_and(|session| {
                ticket == session.join_ticket
                    && unsafe { Self::parse(&session.server_address) }.and_then(|current| current.target()) == Some(target)
            })
    }

    /// # Safety
    /// `url` must be the live native travel string; the `parse` contract applies.
    pub unsafe fn read_travel_url(url: *const TCHAR) -> Option<String> {
        let raw = unsafe { FString::copy_utf16_z_bounded(url, JOIN_OPTIONS_CONTENT_LIMIT) }.ok()?;
        Self::within_budget(&raw).then_some(raw)
    }

    /// Parse the complete URL using native option and duplicate-key semantics.
    /// Host login callers supply options only; travel callers supply a destination.
    /// # Safety
    /// Native bindings and URL configuration must be ready; game-thread only.
    pub unsafe fn parse(raw: &str) -> Option<Self> {
        unsafe { Self::resolve(raw, std::ptr::null(), ETravelType::TRAVEL_Absolute) }
    }

    /// # Safety
    /// The parse contract applies. Relative and partial travel require a live base.
    pub unsafe fn resolve(raw: &str, base: *const FURL, travel_type: ETravelType) -> Option<Self> {
        if !Self::within_budget(raw) {
            return None;
        }
        let furl = unsafe { FURL::resolve(base, &FString::from(raw), travel_type) };
        (furl.valid != 0).then_some(Self { furl })
    }

    /// Classify travel URLs; options-only host requests have no destination.
    pub fn is_local(&self) -> bool {
        Self::url_is_local(&self.furl)
    }

    pub fn url_is_local(url: &FURL) -> bool {
        url.host.is_empty() || url.host.copy_to_string_bounded(HOST_STORAGE_LIMIT).is_ok_and(|host| host.is_empty())
    }

    pub fn target(&self) -> Option<SocketAddr> {
        Self::url_target(&self.furl)
    }

    pub fn url_target(url: &FURL) -> Option<SocketAddr> {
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
    /// Initialized native bindings; game-thread only.
    pub unsafe fn has_option(&self, key: &str) -> bool {
        let key = FString::from(key);
        !unsafe { (&self.furl as *const FURL).GetOption(key.as_ptr(), std::ptr::null()) }.is_null()
    }

    /// # Safety
    /// Initialized native bindings; game-thread only.
    pub unsafe fn playfab_id(&self) -> Result<Option<String>, AdmissionError> {
        let account = unsafe { self.option("PlayFabId=", PLAYFAB_ID_CONTENT_LIMIT) }?;
        if account.as_deref().is_some_and(|id| !Self::valid_account(id)) {
            return Err(AdmissionError::Rejected);
        }
        Ok(account)
    }

    /// # Safety
    /// Initialized native bindings; game-thread only. Presence is not authentication.
    unsafe fn ticket(&self) -> Result<Option<String>, AdmissionError> {
        unsafe { self.option("UnofficialTicket=", JOIN_OPTIONS_CONTENT_LIMIT) }
    }

    /// # Safety
    /// Initialized native bindings; game-thread only.
    pub unsafe fn destination_password(&self) -> Result<Option<String>, AdmissionError> {
        unsafe { self.option("Password=", JOIN_OPTIONS_CONTENT_LIMIT) }
    }

    /// # Safety
    /// Initialized native bindings; game-thread only.
    pub unsafe fn verify(&self) -> Result<GameAdmissionClaims, &'static str> {
        unsafe { self.check(AdmissionLease::verify) }
    }

    /// A login attempt consumes admission even if a later identity/native check fails.
    /// # Safety
    /// Initialized native bindings; game-thread only.
    pub unsafe fn consume(&self) -> Result<GameAdmissionClaims, &'static str> {
        unsafe { self.check(AdmissionLease::consume) }
    }

    unsafe fn check(
        &self,
        validate: impl FnOnce(&AdmissionLease, &str) -> Result<GameAdmissionClaims, AdmissionError>,
    ) -> Result<GameAdmissionClaims, &'static str> {
        let account = unsafe { self.playfab_id() }.map_err(rejection)?;
        let token = unsafe { self.ticket() }.map_err(rejection)?;
        let (account, token) = match (account.as_deref(), token.as_deref()) {
            (None, None) => return Err(UPDATE_PLUGIN),
            (None, _) => return Err("Join request contained no playfab ID."),
            (_, None) => return Err("Join request contained no token."),
            (Some(account), Some(token)) if admission_ticket(token) => (account, token),
            _ => return Err(UPDATE_PLUGIN),
        };
        let registration = globals()
            .registration
            .lock()
            .map_err(|_| rejection(AdmissionError::KeysUnavailable))?;
        let admissions = registration
            .as_ref()
            .ok_or(AdmissionError::KeysUnavailable)
            .and_then(|reg| reg.admissions())
            .map_err(rejection)?;
        Self::require_account(validate(admissions, token).map_err(rejection)?, account)
    }

    /// Build fresh travel without inheriting options, map, or portal.
    /// # Safety
    /// Initialized native bindings and URL configuration; game-thread only.
    pub unsafe fn signed_url(
        target: SocketAddr,
        account: &str,
        ticket: &str,
        password: Option<&str>,
    ) -> Option<FString> {
        if !admission_ticket(ticket) || !Self::valid_account(account) {
            return None;
        }
        let furl = unsafe { FURL::from_text(&FString::from(target.to_string().as_str())) };
        if furl.valid == 0 {
            return None;
        }
        let mut request = Self { furl };
        request.furl.map = FString::new();
        request.furl.portal = FString::new();
        Self::signed_options(account, ticket, password, |key, value| unsafe {
            request.add_option(key, value);
        });
        let url = unsafe { request.furl.to_native_string() };
        let text = url.copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT).ok()?;
        (text.len() <= JOIN_OPTIONS_CONTENT_LIMIT).then_some(url)
    }

    fn signed_options(account: &str, ticket: &str, password: Option<&str>, mut add: impl FnMut(&str, &str)) {
        add("PlayFabId", &account.to_ascii_uppercase());
        add("UnofficialTicket", ticket);
        if let Some(password) = password {
            add("Password", password);
        }
    }

    pub fn valid_account(id: &str) -> bool {
        !id.is_empty() && id.len() <= PLAYFAB_ID_CONTENT_LIMIT && id.bytes().all(|b| b.is_ascii_hexdigit())
    }

    fn within_budget(raw: &str) -> bool {
        raw.len() <= JOIN_OPTIONS_CONTENT_LIMIT && !raw.bytes().any(|byte| byte.is_ascii_control())
    }

    unsafe fn add_option(&mut self, key: &str, value: &str) {
        let option = FString::from(format!("{key}={value}").as_str());
        unsafe { (&mut self.furl as *mut FURL).AddOption(option.as_ptr()) };
    }

    unsafe fn option(&self, key: &str, content_limit: usize) -> Result<Option<String>, AdmissionError> {
        let key = FString::from(key);
        let value = unsafe { (&self.furl as *const FURL).GetOption(key.as_ptr(), std::ptr::null()) };
        if value.is_null() {
            return Ok(None);
        }
        unsafe { FString::copy_utf16_z_bounded(value, content_limit) }
            .map(Some)
            .map_err(|_| AdmissionError::Rejected)
    }

    fn require_account(claims: GameAdmissionClaims, account: &str) -> Result<GameAdmissionClaims, &'static str> {
        if claims.sub != account {
            return Err(ACCOUNT_MISMATCH);
        }
        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_options_carry_only_the_current_destination_password() {
        let options = |password| {
            let mut options = Vec::new();
            JoinRequest::signed_options("abc", "new-ticket", password, |key, value| {
                options.push(format!("{key}={value}"));
            });
            options
        };
        assert_eq!(
            options(Some("Mixed=Case")),
            ["PlayFabId=ABC", "UnofficialTicket=new-ticket", "Password=Mixed=Case"]
        );
        assert_eq!(options(None), ["PlayFabId=ABC", "UnofficialTicket=new-ticket"]);
        assert_eq!(options(Some("")).last().unwrap(), "Password=");
    }

    #[test]
    fn admission_input_is_bounded_before_native_parsing() {
        assert!(JoinRequest::within_budget(&"a".repeat(JOIN_OPTIONS_CONTENT_LIMIT)));
        assert!(!JoinRequest::within_budget(&"a".repeat(JOIN_OPTIONS_CONTENT_LIMIT + 1)));
        assert!(!JoinRequest::within_budget("?PlayFabId=ABC\n"));
    }

    #[test]
    fn client_account_is_nonempty_hex_and_bounded() {
        assert!(JoinRequest::valid_account("ABC"));
        for invalid in ["", "nothex", &"a".repeat(PLAYFAB_ID_CONTENT_LIMIT + 1)] {
            assert!(!JoinRequest::valid_account(invalid));
        }
    }

    #[test]
    fn verified_subject_must_match_requested_account() {
        let claims = || {
            serde_json::from_value(serde_json::json!({
                "iss":"https://browser.example", "aud":"urn:unchained:server:test",
                "sub":"ABC", "purpose":"unchained.game-join", "version":2,
                "iat":1, "nbf":1, "exp":61, "jti":"18e532b1-6733-4b5a-9ffb-1cd7838bc7e5"
            }))
            .unwrap()
        };
        assert_eq!(JoinRequest::require_account(claims(), "DEF"), Err(ACCOUNT_MISMATCH));
        assert_eq!(
            JoinRequest::require_account(claims(), "").unwrap_err(),
            ACCOUNT_MISMATCH
        );
        assert_eq!(JoinRequest::require_account(claims(), "ABC").unwrap().sub, "ABC");
    }
}
