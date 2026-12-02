//! Replace native ticket acquisition; retain the native weak completion and travel lifecycle.
use super::admission::{self, AdmissionProof};
use crate::unchained::{features::server_browser::join_request::JoinRequest, tools::hook_globals::cli_args};
use std::net::{IpAddr, SocketAddr};
use unchained_sdk::Chivalry2::{
    Engine::TSharedPtrIHttpRequest,
    Plugins::OnlineSubsystemPlayFab::{
        JoinTicketInterop::{game_session_ticket, JoinTicketDelegate},
        OpenAPIMerged::OpenAPIClientApi::{GenericRequest, OpenAPIClientAPI},
    },
};

#[unchained_macros_core::bind_func_detour(OpenAPIClientAPI::GetPost_GetJoinTicket, || !cli_args().no_validate_players)]
pub(super) unsafe fn get_join_ticket_detour(
    api: *mut OpenAPIClientAPI,
    result: *mut TSharedPtrIHttpRequest,
    request: *mut GenericRequest,
    delegate: *mut JoinTicketDelegate,
) -> *mut TSharedPtrIHttpRequest {
    // Even a rejected join supersedes the previous completion.
    admission::cancel_pending_admission();
    if result.is_null() {
        return result;
    }
    // Native caller checks for an empty request and reports join failure itself.
    unsafe { result.cast::<[usize; 2]>().write([0; 2]) };
    let PreparedJoin { delegate, proof } = match unsafe { prepare_join(api, request, delegate) } {
        Ok(join) => join,
        Err(error) => {
            swarn!("Aborting: {error}");
            return result;
        }
    };
    unsafe {
        proof.start_native(delegate, || {
            // The caller requires a request handle; never submit this request.
            api.CreateHttpRequest(result, request);
            *result.cast::<usize>() != 0
        });
    }
    result
}

struct PreparedJoin {
    delegate: JoinTicketDelegate,
    proof: AdmissionProof,
}

unsafe fn prepare_join(
    api: *mut OpenAPIClientAPI,
    request: *mut GenericRequest,
    delegate: *mut JoinTicketDelegate,
) -> Result<PreparedJoin, &'static str> {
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
    let account = unsafe { admission::local_account() }.ok_or("Local PlayFab account unavailable")?;
    let proof = unsafe { AdmissionProof::new(SocketAddr::new(ip, port), account) }?;
    Ok(PreparedJoin { delegate, proof })
}

/// Native ownership selects the transport path; host verification remains authoritative.
pub(super) unsafe fn owns_admission(request: &JoinRequest) -> bool {
    let Some(target) = request.target() else {
        return false;
    };
    let Ok(Some(ticket)) = (unsafe { request.ticket() }) else {
        return false;
    };
    if !server_browser_client_sdk::playfab::admission_ticket(&ticket) {
        return false;
    }
    let Some((address, current_ticket)) = (unsafe { game_session_ticket() }) else {
        return false;
    };
    ticket == current_ticket
        && unsafe { JoinRequest::parse(&address) }.and_then(|current| current.target()) == Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_rejects_null_inputs_before_native_access() {
        let result = unsafe { prepare_join(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        assert_eq!(result.err(), Some("Null native API or request"));
    }
}
