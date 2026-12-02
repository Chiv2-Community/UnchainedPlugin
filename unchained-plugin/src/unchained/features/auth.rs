//! PlayFab account-control proofs and native join admission.
pub(crate) mod continuation;

use crate::unchained::{
    features::server_browser::limits::*,
    tools::hook_globals::{cli_args, globals},
};
use server_browser_client_sdk::{
    admission::AdmissionError,
    admission_lease::AdmissionLease,
    models::GameAdmissionClaims,
    playfab::{self, admission_ticket},
};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::Plugins::OnlineSubsystemPlayFab::IdentityInterop::OnlineIdentity;
use unchained_sdk::Chivalry2::{
    Engine::{AController, APlayerController, FString, UGameplayStatics, UObjectType, FURL},
    TBL::ATBLPlayerState,
};

pub(crate) struct AdmissionProof {
    target: SocketAddr,
    account: String,
    backend: String,
    credential: String,
}

impl AdmissionProof {
    /// # Safety
    /// Read the local PlayFab identity on the game thread with native bindings initialized.
    pub(crate) unsafe fn new(target: SocketAddr, account: &str) -> Result<Self, &'static str> {
        let backend =
            playfab::trusted_backend(&cli_args().server_browser_backend).ok_or("Invalid server-browser backend URL")?;
        let identity = unsafe { OnlineIdentity::get("PlayFab") }.ok_or("PlayFab identity interface unavailable")?;
        let credential = unsafe { identity.auth_token() }.ok_or("PlayFab credential unavailable")?;
        Ok(Self {
            target,
            account: account.to_owned(),
            backend,
            credential,
        })
    }

    pub(crate) async fn issue(self) -> Option<String> {
        let attempt = playfab::issue_admission(&self.backend, self.target, &self.account, &self.credential).await?;
        if !attempt.cleanup_verified {
            swarn!("PlayFab join-proof cleanup could not be confirmed; a public commitment may remain");
        }
        sinfo!(
            "PlayFab account-control proof completed: grant={} cleanup_verified={}",
            attempt.ticket.is_some(),
            attempt.cleanup_verified
        );
        attempt.ticket
    }
}

pub(crate) unsafe fn local_account() -> Option<String> {
    let world = globals().world()?;
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    unsafe { controller_account(controller) }
}

pub(crate) unsafe fn controller_account(controller: *mut APlayerController) -> Option<String> {
    let controller = unsafe { controller.cast::<AController>().as_ref() }?;
    let state = unsafe { ATBLPlayerState::from_ptr(controller.player_state) }?;
    let account = unsafe { state.playfab_oss_unique_id.to_native_string() }?;
    JoinRequest::valid_account(&account).then(|| account.to_ascii_uppercase())
}

pub(crate) struct JoinRequest {
    furl: FURL,
}

impl JoinRequest {
    /// Select native travel only for the current session's ticket and destination.
    /// # Safety
    /// Native URL and PlayFab bindings must be initialized; game-thread only.
    pub(crate) unsafe fn matches_native_session(&self) -> bool {
        use unchained_sdk::Chivalry2::Plugins::OnlineSubsystemPlayFab::JoinTicketInterop::game_session_ticket;

        let Some(target) = self.target() else { return false };
        let Ok(Some(ticket)) = (unsafe { self.ticket() }) else {
            return false;
        };
        admission_ticket(&ticket)
            && unsafe { game_session_ticket() }.is_some_and(|(address, current_ticket)| {
                ticket == current_ticket
                    && unsafe { Self::parse(&address) }.and_then(|current| current.target()) == Some(target)
            })
    }

    /// # Safety
    /// `url` must be the live native travel string; the `parse` contract applies.
    pub unsafe fn from_travel_url(url: *const u16) -> Option<Self> {
        let raw = unsafe { FString::copy_utf16_z_bounded(url, JOIN_OPTIONS_CONTENT_LIMIT) }.ok()?;
        unsafe { Self::parse(&raw) }
    }

    /// Parse the complete URL using native option and duplicate-key semantics.
    /// Host login callers supply options only; travel callers supply a destination.
    /// # Safety
    /// Native bindings and URL configuration must be ready; game-thread only.
    pub unsafe fn parse(raw: &str) -> Option<Self> {
        if !Self::within_budget(raw) {
            return None;
        }
        let furl = unsafe { FURL::from_text(&FString::from(raw)) };
        (furl.valid != 0).then_some(Self { furl })
    }

    /// Classify travel URLs; options-only host requests have no destination.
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
    pub unsafe fn destination_password(&self) -> Result<Option<String>, AdmissionError> {
        unsafe { self.option("Password=", JOIN_OPTIONS_CONTENT_LIMIT) }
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
    pub unsafe fn signed(target: SocketAddr, account: &str, ticket: &str, password: Option<&str>) -> Option<Self> {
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
        Some(request)
    }

    fn signed_options(account: &str, ticket: &str, password: Option<&str>, mut add: impl FnMut(&str, &str)) {
        add("PlayFabId", &account.to_ascii_uppercase());
        add("UnofficialTicket", ticket);
        if let Some(password) = password {
            add("Password", password);
        }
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
    fn missing_controller_has_no_local_account() {
        assert_eq!(unsafe { controller_account(std::ptr::null_mut()) }, None);
    }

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
