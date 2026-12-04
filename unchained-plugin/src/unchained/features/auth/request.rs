//! Native URL transport and admission fields.
use crate::unchained::features::server_browser::limits::*;
use server_browser_client_sdk::{admission::AdmissionError, playfab::admission_ticket};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::Engine::{ETravelType, FString, FURL, TCHAR};

pub(crate) struct JoinRequest {
    furl: FURL,
}

impl JoinRequest {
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
        if !Self::within_budget(raw)
            || (!matches!(travel_type, ETravelType::TRAVEL_Absolute) && base.is_null())
        {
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
    pub(super) unsafe fn ticket(&self) -> Result<Option<String>, AdmissionError> {
        unsafe { self.option("UnofficialTicket=", JOIN_OPTIONS_CONTENT_LIMIT) }
    }

    /// # Safety
    /// Initialized native bindings; game-thread only.
    pub unsafe fn destination_password(&self) -> Result<Option<String>, AdmissionError> {
        unsafe { self.option("Password=", JOIN_OPTIONS_CONTENT_LIMIT) }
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

}
