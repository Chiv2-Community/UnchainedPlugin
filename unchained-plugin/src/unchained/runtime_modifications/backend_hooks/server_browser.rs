//! Server-browser request routing, endpoint overrides, and request-token handling.

use crate::unchained::features::server_browser::limits::MATCHMAKE_BODY_STORAGE_LIMIT;
use crate::unchained::features::server_browser::urls::playfab_matchmake_url;
use crate::unchained::tools::hook_globals::cli_args;
use server_browser_client::models::MatchmakeRequest;
use std::ffi::c_void;
use unchained_sdk::Chivalry2::Engine::FString;
use unchained_sdk::Chivalry2::Engine::TSharedPtrIHttpRequest;
use unchained_sdk::Chivalry2::Engine::TSharedRefIHttpRequest;
use unchained_sdk::Chivalry2::Plugins::OnlineSubsystemPlayFab::OpenAPIMerged::OpenAPIClientApi::*;
use unchained_sdk::Chivalry2::Plugins::OnlineSubsystemPlayFab::PlayFabCpp::Core::PlayFabResultHandler::*;

/// # Safety
/// Arguments must satisfy the request's native ABI and game-thread lifetime rules.
#[unchained_macros_core::bind_func_detour(OpenAPIClientAPI::GetPost_GetMotd)]
pub unsafe fn get_post_get_motd_detour(
    this: *mut OpenAPIClientAPI,
    result: *mut TSharedPtrIHttpRequest,
    request: *mut GenericRequest,
    delegate: *mut c_void,
) -> *mut TSharedPtrIHttpRequest {
    unsafe { with_backend_request(this, request, || this.GetPost_GetMotd(result, request, delegate)) }
}

/// # Safety
/// Arguments must satisfy the request's native ABI and game-thread lifetime rules.
#[unchained_macros_core::bind_func_detour(OpenAPIClientAPI::GetPost_GetCurrentGames)]
pub unsafe fn get_post_get_current_games_detour(
    this: *mut OpenAPIClientAPI,
    result: *mut TSharedPtrIHttpRequest,
    request: *mut GenericRequest,
    delegate: *mut c_void,
) -> *mut TSharedPtrIHttpRequest {
    unsafe {
        with_backend_request(this, request, || {
            this.GetPost_GetCurrentGames(result, request, delegate)
        })
    }
}

#[unchained_macros_core::bind_func_detour(PlayFabRequestHandler::SendRequest)]
pub(crate) unsafe fn send_request_detour(
    storage: *mut TSharedRefIHttpRequest,
    url: *mut FString,
    body: *mut FString,
    key: *mut FString,
    value: *mut FString,
) -> *mut TSharedRefIHttpRequest {
    let url_text = unsafe { (*url).to_string() };
    let (target_url, sanitized_body) = match url_text.as_str() {
        "https://EBF8D.playfabapi.com/Client/Matchmake?sdk=Chiv2_Version" => {
            let target = playfab_matchmake_url(&cli_args().server_browser_backend);
            let json = unsafe { body.as_ref() }
                .and_then(|s| s.copy_to_string_bounded(MATCHMAKE_BODY_STORAGE_LIMIT).ok())
                .and_then(|s| matchmake_body(&s))
                .unwrap_or_else(|| "{}".into());
            (FString::from(target.as_str()), FString::from(json.as_str()))
        }
        "https://EBF8D.playfabapi.com/Match/GetMatchmakingTicket?sdk=Chiv2_Version" => {
            (FString::from("http://localhost"), FString::from("{}"))
        }
        _ => return unsafe { PlayFabRequestHandler::SendRequest(storage, url, body, key, value) },
    };
    let mut url = target_url;
    let mut body = sanitized_body;
    let mut key = FString::from("Content-Type");
    let mut value = FString::from("application/json");
    unsafe { PlayFabRequestHandler::SendRequest(storage, &mut url, &mut body, &mut key, &mut value) }
}

fn matchmake_body(raw: &str) -> Option<String> {
    let request: MatchmakeRequest = serde_json::from_str(raw).ok()?;
    // Reconstruct the allowlist instead of forwarding incoming request fields.
    serde_json::to_string(&MatchmakeRequest::new(request.lobby_id)).ok()
}

pub(crate) unsafe fn with_backend_request(
    this: *mut OpenAPIClientAPI,
    request: *mut GenericRequest,
    call: impl FnOnce() -> *mut TSharedPtrIHttpRequest + std::panic::UnwindSafe,
) -> *mut TSharedPtrIHttpRequest {
    let (this, request) = match unsafe { (this.as_mut(), request.as_mut()) } {
        (Some(this), Some(request)) => (this, request),
        (None, _) => {
            serror!("OpenAPIClientAPI was null");
            return std::ptr::null_mut();
        }
        (_, None) => {
            serror!("Request was null");
            return std::ptr::null_mut();
        }
    };
    let url = crate::unchained::features::server_browser::urls::tbio_base_url(
        &crate::unchained::tools::hook_globals::cli_args().server_browser_backend,
    );
    let backend_url = FString::from(url.as_str());
    let empty_token = FString::from("");
    let old_url = std::mem::replace(&mut this.url_base, backend_url);
    let old_token = std::mem::replace(&mut request.token, empty_token);
    let result = std::panic::catch_unwind(call);
    this.url_base = old_url;
    request.token = old_token;
    match result {
        Ok(response) => response,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matchmaking_forwards_only_registration_id() {
        let id = "18e532b1-6733-4b5a-9ffb-1cd7838bc7e4";
        let input = serde_json::json!({"LobbyId":id,"Ticket":"private","CustomTags":{"nested":"secret"}});
        assert_eq!(
            matchmake_body(&input.to_string()),
            Some(format!("{{\"LobbyId\":\"{id}\"}}"))
        );
        for raw in [
            r#"{"Ticket":"private"}"#,
            r#"{"LobbyId":42}"#,
            r#"{"LobbyId":"18e532b1-6733-4b5a-9ffb-1cd7838bc7e4","LobbyId":"18e532b1-6733-4b5a-9ffb-1cd7838bc7e5"}"#,
            "invalid json",
        ] {
            assert!(matchmake_body(raw).is_none());
        }
        // Registry lookup, not this forwarding hook, validates lobby existence.
        assert_eq!(
            matchmake_body(r#"{"LobbyId":"unknown","Ticket":"private"}"#).as_deref(),
            Some(r#"{"LobbyId":"unknown"}"#)
        );
    }

    #[test]
    fn invalid_request_pointers_do_not_call_native_code_or_prepare_overrides() {
        let client = std::ptr::null_mut::<OpenAPIClientAPI>();
        let request = std::ptr::null_mut::<GenericRequest>();
        let result = unsafe { with_backend_request(client, request, || panic!("must not call native code")) };
        assert!(result.is_null());
    }
}
