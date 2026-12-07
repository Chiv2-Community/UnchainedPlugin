//! Native URL parsing and serialization for admission hooks.
use crate::unchained::features::auth::valid_account_id_string;
use crate::unchained::features::server_browser::limits::*;
use server_browser_client_sdk::{admission::AdmissionError, playfab::admission_ticket};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::Engine::{ETravelType, FString, FURL, TCHAR};

pub(super) struct TravelUrl {
    furl: FURL,
}

#[derive(PartialEq, Eq)]
pub(super) enum Destination {
    Local,
    Remote(SocketAddr),
    Invalid,
}

impl Destination {
    pub(super) fn from_url(url: &FURL) -> Self {
        if url.host.is_empty() {
            return Self::Local;
        }
        let Ok(host) = url.host.copy_to_string_bounded(HOST_STORAGE_LIMIT) else { return Self::Invalid };
        if host.is_empty() {
            return Self::Local;
        }
        let Ok(ip) = host.parse::<IpAddr>() else { return Self::Invalid };
        let Ok(port) = u16::try_from(url.port) else { return Self::Invalid };
        if port == 0 || !url.protocol.copy_to_string_bounded(SCHEME_STORAGE_LIMIT).is_ok_and(|p| p == "unreal") {
            return Self::Invalid;
        }
        Self::Remote(SocketAddr::new(ip, port))
    }
}

impl TravelUrl {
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
    pub fn destination(&self) -> Destination {
        Destination::from_url(&self.furl)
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
        let account = unsafe { self.option("PlayFabId=", crate::unchained::tools::playfab_id::MAX_LEN) }?;
        if account.as_deref().is_some_and(|id| !valid_account_id_string(id)) {
            return Err(AdmissionError::Rejected);
        }
        Ok(account)
    }

    /// # Safety
    /// Initialized native bindings; game-thread only. Presence is not authentication.
    pub unsafe fn ticket(&self) -> Result<Option<String>, AdmissionError> {
        unsafe { self.option("UnofficialTicket=", JOIN_OPTIONS_CONTENT_LIMIT) }
    }

    /// Keep the explicitly parsed map, portal and options, but use the resolved destination.
    /// # Safety
    /// Initialized native bindings and URL configuration; game-thread only.
    pub unsafe fn with_admission(
        mut self,
        target: SocketAddr,
        account: &str,
        ticket: &str,
    ) -> Option<FString> {
        if !admission_ticket(ticket) || !valid_account_id_string(account) {
            return None;
        }
        self.furl.protocol = FString::from("unreal");
        self.furl.host = FString::from(target.ip().to_string().as_str());
        self.furl.port = i32::from(target.port());
        // UE AddOption replaces an existing key case-insensitively.
        unsafe {
            self.add_option("PlayFabId", &account.to_ascii_uppercase());
            self.add_option("UnofficialTicket", ticket);
        }
        let url = unsafe { self.furl.to_native_string() };
        let text = url.copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT).ok()?;
        Self::within_budget(&text).then_some(url)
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
    fn admission_input_is_bounded_before_native_parsing() {
        assert!(TravelUrl::within_budget(&"a".repeat(JOIN_OPTIONS_CONTENT_LIMIT)));
        assert!(!TravelUrl::within_budget(&"a".repeat(JOIN_OPTIONS_CONTENT_LIMIT + 1)));
        assert!(!TravelUrl::within_budget("?PlayFabId=ABC\n"));
    }
}
