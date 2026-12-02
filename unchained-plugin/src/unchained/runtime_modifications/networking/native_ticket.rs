//! Replace native ticket acquisition; retain the native weak completion and travel lifecycle.
use super::client_admission;
use crate::unchained::{
    features::{server_browser::join_request::JoinRequest, tokio_runtime::TOKIO_RUNTIME},
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::hook_globals::cli_args,
};
use std::{
    cell::RefCell,
    net::{IpAddr, SocketAddr},
    sync::atomic::{AtomicU64, Ordering},
};
use unchained_sdk::Chivalry2::{
    Engine::TSharedPtrIHttpRequest,
    Plugins::OnlineSubsystemPlayFab::{
        IdentityInterop::OnlineIdentity,
        JoinTicketInterop::{game_session_ticket, JoinTicketDelegate},
        OpenAPIMerged::OpenAPIClientApi::{GenericRequest, OpenAPIClientAPI},
    },
};

struct PreparedJoin {
    delegate: JoinTicketDelegate,
    target: SocketAddr,
    account: String,
    credential: String,
    backend: String,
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
    let account = unsafe { client_admission::local_account() }.ok_or("Local PlayFab account unavailable")?;
    let identity = unsafe { OnlineIdentity::get("PlayFab") }.ok_or("PlayFab identity interface unavailable")?;
    let credential = unsafe { identity.auth_token() }.ok_or("PlayFab credential unavailable")?;
    let backend = server_browser_client_sdk::playfab::trusted_backend(&cli_args().server_browser_backend)
        .ok_or("Invalid server-browser backend URL")?;
    Ok(PreparedJoin {
        delegate,
        target: SocketAddr::new(ip, port),
        account,
        credential,
        backend,
    })
}

#[unchained_macros_core::bind_func_detour(OpenAPIClientAPI::GetPost_GetJoinTicket, || !cli_args().no_validate_players)]
unsafe fn acquire_native_join_ticket(
    api: *mut OpenAPIClientAPI,
    result: *mut TSharedPtrIHttpRequest,
    request: *mut GenericRequest,
    delegate: *mut JoinTicketDelegate,
) -> *mut TSharedPtrIHttpRequest {
    if result.is_null() {
        return result;
    }
    // Native caller checks for an empty request and reports join failure itself.
    unsafe { result.cast::<[usize; 2]>().write([0; 2]) };
    let PreparedJoin {
        delegate,
        target,
        account,
        credential,
        backend,
    } = match unsafe { prepare_join(api, request, delegate) } {
        Ok(join) => join,
        Err(error) => {
            swarn!("Native join cancelled: {error}");
            return result;
        }
    };
    client_admission::cancel_pending_admission();
    let Ok(permit) = client_admission::CLIENT_SLOT.try_acquire() else {
        swarn!("Admission acquisition already pending; native join cancelled");
        return result;
    };
    // Preserve the native return/ownership contract without submitting its
    // credential-bearing HTTP request. Only the SDK performs authentication.
    unsafe { api.CreateHttpRequest(result, request) };
    if unsafe { *result.cast::<usize>() } == 0 {
        return result;
    }
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    PENDING.with(|pending| *pending.borrow_mut() = Some((generation, delegate)));
    sinfo!("Native join-ticket acquisition replaced with SDK account-control proof");
    drop(TOKIO_RUNTIME.spawn(async move {
        let ticket = client_admission::issue_admission(&backend, target, &account, &credential).await;
        run_on_game_thread(move || {
            // Completion can synchronously start the next native lifecycle step.
            drop(permit);
            let delegate = PENDING.with(|pending| {
                let mut pending = pending.borrow_mut();
                if pending.as_ref().is_some_and(|(current, _)| *current == generation) {
                    pending.take().map(|(_, delegate)| delegate)
                } else {
                    None
                }
            });
            if let Some(delegate) = delegate {
                sinfo!(
                    "Completing native join-ticket acquisition: granted={}",
                    ticket.is_some()
                );
                unsafe { delegate.complete(ticket.as_deref()) };
            }
        });
    }));
    result
}

pub(super) fn cancel() {
    let pending = PENDING.with(|pending| pending.borrow_mut().take());
    if let Some((_, delegate)) = pending {
        // Native failure completion removes the named session and notifies the
        // original join owner; dropping the callback alone would strand it.
        unsafe { delegate.complete(None) };
    }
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

static GENERATION: AtomicU64 = AtomicU64::new(0);
thread_local! {
    // Never move native delegate ownership or reference-count work off the game thread.
    static PENDING: RefCell<Option<(u64, JoinTicketDelegate)>> = const { RefCell::new(None) };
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
