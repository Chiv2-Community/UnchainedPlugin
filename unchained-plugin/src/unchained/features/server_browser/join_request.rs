//! Admission policy and travel construction over an owned native URL.
use super::limits::*;
use server_browser_client_sdk::{
    admission::AdmissionError, admission_lease::AdmissionLease, models::GameAdmissionClaims, playfab::admission_ticket,
};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::Engine::{FString, UGameplayStatics, FURL};

pub(crate) struct JoinRequest {
    furl: FURL,
}

impl JoinRequest {
    /// Parse the destination and retain only UE's first matching admission fields.
    /// Raw options never reach FURL's config-mutating `?-Key` handling.
    ///
    /// # Safety
    /// Native bindings and URL configuration must be ready; game-thread only.
    pub unsafe fn parse(raw: &str) -> Option<Self> {
        if !Self::within_budget(raw) {
            return None;
        }
        let (destination, options) = raw.split_once('?').unwrap_or((raw, ""));
        if destination.contains('#') {
            return None;
        }
        let furl = unsafe { FURL::from_text(&FString::from(destination)) };
        if furl.valid == 0 {
            return None;
        }
        let mut request = Self { furl };
        if !options.is_empty() {
            let options = &raw[destination.len()..];
            for key in ["PlayFabId", "UnofficialTicket"] {
                let native_key = FString::from(key);
                if unsafe { UGameplayStatics::has_option(FString::from(options), &native_key) } {
                    let value = unsafe { UGameplayStatics::parse_option(FString::from(options), &native_key) };
                    let mut option = FString::from(format!("{key}=").as_str());
                    // ParseOption returns owned native storage, including its terminator.
                    unsafe {
                        (&mut option as *mut FString).AppendChars(value.as_ptr(), value.len().saturating_sub(1) as i32);
                        (&mut request.furl as *mut FURL).AddOption(option.as_ptr());
                    }
                }
            }
        }
        Some(request)
    }

    pub fn is_local(&self) -> bool {
        self.furl.host.is_empty()
            || self
                .furl
                .host
                .copy_to_string_bounded(HOST_STORAGE_LIMIT)
                .ok()
                .is_some_and(|host| host.is_empty())
    }

    pub fn target(&self) -> Option<SocketAddr> {
        let protocol = self.furl.protocol.copy_to_string_bounded(SCHEME_STORAGE_LIMIT).ok()?;
        if protocol != "unreal" {
            return None;
        }
        let host = self.furl.host.copy_to_string_bounded(HOST_STORAGE_LIMIT).ok()?;
        let ip: IpAddr = host.parse().ok()?;
        let port = u16::try_from(self.furl.port).ok().filter(|port| *port != 0)?;
        Some(SocketAddr::new(ip, port))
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
    pub unsafe fn ticket(&self) -> Result<Option<String>, AdmissionError> {
        unsafe { self.option("UnofficialTicket=", JOIN_OPTIONS_CONTENT_LIMIT) }
    }

    /// # Safety
    /// Initialized native bindings; game-thread only.
    pub unsafe fn verify(&self, admissions: &AdmissionLease) -> Result<GameAdmissionClaims, AdmissionError> {
        let (account, token) = unsafe { self.admission_fields() }?;
        Self::require_account(admissions.verify(&token)?, &account)
    }

    /// A login attempt consumes admission even if a later identity/native check fails.
    /// # Safety
    /// Initialized native bindings; game-thread only.
    pub unsafe fn consume(&self, admissions: &AdmissionLease) -> Result<GameAdmissionClaims, AdmissionError> {
        let (account, token) = unsafe { self.admission_fields() }?;
        Self::require_account(admissions.consume(&token)?, &account)
    }

    /// Build fresh travel without inheriting options, map, or portal.
    /// # Safety
    /// Initialized native bindings and URL configuration; game-thread only.
    pub unsafe fn signed(target: SocketAddr, account: &str, ticket: &str) -> Option<Self> {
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
        unsafe {
            request.add_option("PlayFabId", &account.to_ascii_uppercase());
            request.add_option("UnofficialTicket", ticket);
        }
        Some(request)
    }

    /// # Safety
    /// Initialized native bindings; game-thread only.
    pub unsafe fn to_url(&self) -> Option<FString> {
        let url = unsafe { self.furl.to_native_string() };
        let text = url.copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT).ok()?;
        (text.len() <= JOIN_OPTIONS_CONTENT_LIMIT).then_some(url)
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

    unsafe fn admission_fields(&self) -> Result<(String, String), AdmissionError> {
        let account = unsafe { self.playfab_id() }?.ok_or(AdmissionError::Rejected)?;
        let token = unsafe { self.ticket() }?.ok_or(AdmissionError::Rejected)?;
        Ok((account, token))
    }

    fn require_account(claims: GameAdmissionClaims, account: &str) -> Result<GameAdmissionClaims, AdmissionError> {
        if claims.sub != account {
            return Err(AdmissionError::Rejected);
        }
        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            JoinRequest::require_account(claims(), "DEF"),
            Err(AdmissionError::Rejected)
        );
        assert_eq!(
            JoinRequest::require_account(claims(), "").unwrap_err(),
            AdmissionError::Rejected
        );
        assert_eq!(JoinRequest::require_account(claims(), "ABC").unwrap().sub, "ABC");
    }
}
