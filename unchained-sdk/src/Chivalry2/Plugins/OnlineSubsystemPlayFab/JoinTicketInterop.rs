//! Integration aliases for the native GetJoinTicket completion specialization.
//! Current Steam/EGS: request 0x14139f8a0, completion 0x1414b9120.
//! Native source unavailable; these are sparse binary-recovered views.
use super::IdentityInterop::{playfab_subsystem, OnlineSharedPtr};
use super::OnlineSessionInterfacePlayFab::FOnlineSessionPlayFab;
use crate::Chivalry2::Engine::{FName, FString, GMalloc};
use crate::Chivalry2::Plugins::OnlineSubsystem::OnlineSubsystemTypes::EOnlineSessionState;

// UTF-16 storage units, including the terminator.
const JOIN_HOST_STORAGE_LIMIT: usize = 256;
const JOIN_TICKET_STORAGE_LIMIT: usize = 32 * 1024 + 1;

#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
struct SessionInterfaceView {
    #[vtable(offset(0x30);
        GetNamedSession(self: *const Self, name: FName) -> *const NamedSessionView;
    )]
    vtable: *const (),
}

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
struct NamedSessionView {
    _prefix: [u8; 0xe8],
    info: *const SessionInfoView,
    _details: [u8; 0x58],
    state: EOnlineSessionState,
}

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
struct SessionInfoView {
    _prefix: [u8; 0x60],
    address: FString,
    ticket: FString,
}

/// Snapshot of the active native GameSession's join credentials.
pub struct GameSessionTicket {
    pub server_address: String,
    pub join_ticket: String,
}

/// Read native-owned ticket state, not a plugin-issued-ticket cache.
/// # Safety
/// Native bindings must be ready; game-thread only. The PlayFab session
/// interface must own its native FOnlineSessionInfoPlayFab specialization.
pub unsafe fn game_session_ticket() -> Option<GameSessionTicket> {
    let subsystem = unsafe { playfab_subsystem() }?;
    let mut session = OnlineSharedPtr::default();
    unsafe { subsystem.as_ptr().GetSessionInterface(&mut session) };
    if session.object.is_null() {
        return None;
    }
    let name = unsafe { FName::new(&FString::from("GameSession")) };
    let named = unsafe {
        session
            .object
            .cast::<SessionInterfaceView>()
            .GetNamedSession(name)
            .as_ref()
    }?;
    // PlayFab_OnMatchmakeSuccess sets InProgress before broadcasting completion.
    if named.state != EOnlineSessionState::InProgress {
        return None;
    }
    let info = unsafe { named.info.as_ref() }?;
    Some(GameSessionTicket {
        server_address: info.address.copy_to_string_bounded(JOIN_HOST_STORAGE_LIMIT).ok()?,
        join_ticket: info.ticket.copy_to_string_bounded(JOIN_TICKET_STORAGE_LIMIT).ok()?,
    })
}

/// Opaque native response. Only the verified session-join consumer is supported.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct GetJoinTicketPostResponse {
    _opaque: [u8; 0],
}

#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
pub struct JoinTicketDelegateInstance {
    #[vtable(
        offset(0x10);
        GetBoundProgramCounterForTimerManager(self: *const Self) -> u64;
        offset(0x38);
        Destructor(self: *mut Self, deleting: u8) -> *mut Self;
        CreateCopy(self: *const Self, output: *mut JoinTicketDelegate);
        offset(0x50);
        ExecuteIfSafe(self: *const Self, response: *const GetJoinTicketPostResponse) -> bool;
    )]
    vtable: *const (),
}

/// Native FDelegateBase storage for void(const GetJoinTicketPostResponse&).
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
#[derive(Default)]
pub struct JoinTicketDelegate {
    instance: *mut JoinTicketDelegateInstance,
    allocation_units: i32,
    _padding: i32,
}

// Payload of the session's thread-safe SP-method specialization, not arbitrary delegates.
#[repr(C)]
struct SessionJoinCapture {
    _prefix: [u8; 0x28],
    local_user: i32,
    _session_name: [u8; 0x0c],
    _lobby_id: [u8; 0x10],
    host: FString,
    port: i32,
}

// Rust-owned borrowed field adapter. It is never virtually dispatched or destroyed
// as a native response. OnGetJoinTicket reads only Success and Data.Ticket.
#[repr(C)]
struct JoinTicketResultFields {
    _prefix: [u8; 0x38],
    success: i32,
    _content: [u8; 0x3c],
    ticket: FString,
}

impl JoinTicketDelegate {
    /// Clone only the verified session-join specialization through native CreateCopy.
    /// # Safety
    /// Live native delegate from GetPost_GetJoinTicket; game-thread only.
    pub unsafe fn copy_session_join(&self) -> Option<Self> {
        if self.instance.is_null() {
            return None;
        }
        let expected = FOnlineSessionPlayFab::__UNCHAINED_TARGET_OnGetJoinTicket
            .binding()
            .entry_address()?;
        if unsafe { self.instance.GetBoundProgramCounterForTimerManager() } != expected.get() as u64 {
            return None;
        }
        let mut copy = Self::default();
        unsafe { self.instance.CreateCopy(&mut copy) };
        (!copy.instance.is_null()).then_some(copy)
    }

    /// # Safety
    /// A copy returned by copy_session_join; game-thread only.
    pub unsafe fn destination(&self) -> Option<(String, u16)> {
        let capture = unsafe { self.instance.cast::<SessionJoinCapture>().as_ref() }?;
        if capture.local_user != 0 {
            return None;
        }
        let host = capture.host.copy_to_string_bounded(JOIN_HOST_STORAGE_LIMIT).ok()?;
        let port = u16::try_from(capture.port).ok().filter(|port| *port != 0)?;
        Some((host, port))
    }

    /// Complete the retained native weak delegate. It owns ticket storage and
    /// broadcasts the original join-completion lifecycle.
    /// # Safety
    /// A copy returned by copy_session_join; game-thread only. Never pass the
    /// borrowed field adapter to any other consumer or native destructor.
    pub unsafe fn complete(&self, ticket: Option<&str>) -> bool {
        let fields = JoinTicketResultFields {
            _prefix: [0; 0x38],
            success: i32::from(ticket.is_some()),
            _content: [0; 0x3c],
            ticket: ticket.map(FString::from).unwrap_or_default(),
        };
        unsafe {
            self.instance
                .ExecuteIfSafe((&fields as *const JoinTicketResultFields).cast())
        }
    }
}

impl Drop for JoinTicketDelegate {
    fn drop(&mut self) {
        if !self.instance.is_null() {
            unsafe {
                self.instance.Destructor(0);
                GMalloc.read().Free(self.instance.cast());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn recovered_join_layouts() {
        assert_eq!(size_of::<JoinTicketDelegate>(), 0x10);
        assert_eq!(offset_of!(SessionJoinCapture, local_user), 0x28);
        assert_eq!(offset_of!(SessionJoinCapture, host), 0x48);
        assert_eq!(offset_of!(SessionJoinCapture, port), 0x58);
        assert_eq!(offset_of!(JoinTicketResultFields, success), 0x38);
        assert_eq!(offset_of!(JoinTicketResultFields, ticket), 0x78);
        assert_eq!(offset_of!(NamedSessionView, info), 0xe8);
        assert_eq!(offset_of!(NamedSessionView, state), 0x148);
        assert_eq!(offset_of!(SessionInfoView, address), 0x60);
        assert_eq!(offset_of!(SessionInfoView, ticket), 0x70);
    }
}
