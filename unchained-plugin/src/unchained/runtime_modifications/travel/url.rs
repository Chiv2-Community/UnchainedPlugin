//! Native URL parsing and serialization for admission hooks.
use crate::unchained::features::auth::valid_account;
use crate::unchained::features::server_browser::limits::*;
use server_browser_client_sdk::{admission::AdmissionError, playfab::admission_ticket};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::Engine::{ETravelType, FString, FURL, TCHAR};

pub(super) struct TravelUrl {
    furl: FURL,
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
        if account.as_deref().is_some_and(|id| !valid_account(id)) {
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
        if !admission_ticket(ticket) || !valid_account(account) {
            return None;
        }
        self.furl.protocol = FString::from("unreal");
        self.furl.host = FString::from(target.ip().to_string().as_str());
        self.furl.port = i32::from(target.port());
        // Work on the explicit URL, never LastURL. Do not call FURL::RemoveOption:
        // it can also remove matching keys from the engine's config.
        let mut options = std::mem::take(&mut self.furl.op);
        for option in options.as_mut_slice() {
            let text = option.copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT).ok()?;
            if keep_explicit_option(&text) {
                self.furl.op.push(std::mem::take(option));
            }
        }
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

fn keep_explicit_option(option: &str) -> bool {
    let key = option.split_once('=').map_or(option, |(key, _)| key);
    !["PlayFabId", "UnofficialTicket", "restart", "failed", "closed"]
        .iter()
        .any(|blocked| key.eq_ignore_ascii_case(blocked))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_travel_keeps_explicit_native_options_but_not_old_admission_or_control_flags() {
        let options = [
            "Name=Player", "SpectatorOnly=1", "Password=Mixed=Case", "bIsFromInvite",
            "playfabid=ABC", "UnofficialTicket=old", "UnofficialTicketHint=keep",
            "restart", "FAILED=1", "closed",
        ];
        assert_eq!(
            options.into_iter().filter(|option| keep_explicit_option(option)).collect::<Vec<_>>(),
            ["Name=Player", "SpectatorOnly=1", "Password=Mixed=Case", "bIsFromInvite", "UnofficialTicketHint=keep"]
        );
    }

    #[test]
    fn admission_input_is_bounded_before_native_parsing() {
        assert!(TravelUrl::within_budget(&"a".repeat(JOIN_OPTIONS_CONTENT_LIMIT)));
        assert!(!TravelUrl::within_budget(&"a".repeat(JOIN_OPTIONS_CONTENT_LIMIT + 1)));
        assert!(!TravelUrl::within_budget("?PlayFabId=ABC\n"));
    }
}
