//! Replace native ticket acquisition; retain the native weak completion and travel lifecycle.
use crate::unchained::{
    features::auth::{self, continuation, AdmissionProof},
    tools::hook_globals::cli_args,
};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::{
    Engine::TSharedPtrIHttpRequest,
    Plugins::OnlineSubsystemPlayFab::{
        OpenAPIMerged::OpenAPIClientApi::JoinTicketDelegate,
        OpenAPIMerged::OpenAPIClientApi::{GenericRequest, OpenAPIClientAPI},
    },
};

#[unchained_macros_core::bind_func_detour(OpenAPIClientAPI::GetPost_GetJoinTicket, || !cli_args().no_validate_players)]
unsafe fn get_join_ticket_detour(
    api: *mut OpenAPIClientAPI,
    result: *mut TSharedPtrIHttpRequest,
    request: *mut GenericRequest,
    delegate: *mut JoinTicketDelegate,
) -> *mut TSharedPtrIHttpRequest {
    // Wrong-thread calls still have to return initialized native output storage.
    if !result.is_null() {
        unsafe { result.write(TSharedPtrIHttpRequest::empty()) };
    }
    unchained_sdk::macros::require_game_thread!(result);
    // Even a rejected join supersedes the previous completion.
    continuation::cancel_pending_admission();
    if result.is_null() {
        return result;
    }
    if let Err(error) = unsafe { start_join(api, result, request, delegate) } {
        swarn!("Aborting: {error}");
    }
    result
}

unsafe fn start_join(
    api: *mut OpenAPIClientAPI,
    result: *mut TSharedPtrIHttpRequest,
    request: *mut GenericRequest,
    delegate: *mut JoinTicketDelegate,
) -> Result<(), &'static str> {
    if api.is_null() || request.is_null() {
        return Err("Null native API or request");
    }
    let delegate = unsafe { delegate.as_ref() }.ok_or("Missing native completion delegate")?;
    let delegate = unsafe { delegate.copy_session_join() }.ok_or("Unsupported native completion delegate")?;
    let (host, port) = unsafe { delegate.destination() }.ok_or("Invalid native join destination")?;
    let ip = host
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .map_err(|_| "Native join destination is not an IP address")?;
    let account = unsafe { auth::local_account() }.ok_or("Local PlayFab account unavailable")?;
    let proof = AdmissionProof::new(SocketAddr::new(ip, port), &account)?;
    unsafe {
        continuation::start_native(proof, delegate, || {
            // The caller requires a request handle; never submit this request.
            api.CreateHttpRequest(result, request);
            (*result).IsValid()
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_join_outside_the_game_thread_returns_an_empty_request() {
        let mut result = std::mem::MaybeUninit::<TSharedPtrIHttpRequest>::uninit();
        let returned = unsafe {
            get_join_ticket_detour(
                std::ptr::null_mut(),
                result.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(returned, result.as_mut_ptr());
        assert!(!unsafe { result.assume_init() }.IsValid());
    }

    #[test]
    fn preparation_rejects_null_inputs_before_native_access() {
        let mut output = TSharedPtrIHttpRequest::empty();
        let result = unsafe {
            start_join(
                std::ptr::null_mut(),
                &mut output,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(result.err(), Some("Null native API or request"));
    }
}
