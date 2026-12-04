//! Native owner: TBL/Plugins/OnlineSubsystemPlayFab/Source/OnlineSubsystemPlayFab/Public/OnlineSessionInterfacePlayFab.h.
//! Native source unavailable: this header is absent from both checkouts.

use super::OpenAPIMerged::OpenAPIClientApi::GetCurrentGamesPostResponse;
#[cfg(feature = "server_registration")]
use crate::Chivalry2::Engine::{FName, FString};

define_pattern_resolver!(
    FOnlineSessionPlayFab__OnGetCurrentGames,
    ["48 89 4C 24 08 55 53 56 57 41 54 41 55 41 56 48 8D AC 24 60 FE FF FF"]
);
define_pattern_resolver!(
    FOnlineSessionPlayFab__OnGetJoinTicket,
    [
        "48 89 5C 24 18 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 30 FF FF FF 48 81 EC D0 01 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 C0 00 00 00 4C 8B BD 30 01 00 00 45 33 E4 49 8B D9"
    ]
);

define_pattern_resolver!(
    FOnlineSessionPlayFab__PingSomeServers,
    ["4C 8B DC 49 89 4B 08 55 56 41 55 49 8D AB 38 FE FF FF 48 81 EC B0 02 00 00 4C 8D A9 40 03 00 00 48 8B F1"]
);

#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct FOnlineSessionPlayFab {
    _opaque: [u8; 0],
}

#[unchained_macros_core::runtime_bindings]
impl FOnlineSessionPlayFab {
    /// # Safety
    /// Native GetJoinTicket completion arguments, including owned by-value strings.
    /// The result is borrowed for this call; game-thread only.
    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(FOnlineSessionPlayFab__OnGetJoinTicket)]
    pub unsafe fn OnGetJoinTicket(
        self: *mut Self,
        response: *const GetJoinTicketPostResponse,
        local_user: i32,
        session_name: FName,
        #[native_by_value] lobby_id: *mut FString,
        #[native_by_value] join_address: *mut FString,
        port: i32,
    ) {
    }
    #[unchained_macros_core::bind_resolved_func(FOnlineSessionPlayFab__OnGetCurrentGames)]
    pub unsafe fn OnGetCurrentGames(self: *mut Self, response: *mut GetCurrentGamesPostResponse, extra: i32) {}
    #[unchained_macros_core::bind_resolved_func(FOnlineSessionPlayFab__PingSomeServers)]
    pub unsafe fn PingSomeServers(self: *mut Self, max_servers: i32) {}
}

#[cfg(feature = "server_registration")]
use super::OpenAPIMerged::{
    OpenAPIClientApi::JoinTicketDelegate, OpenAPIClientApiOperations::GetJoinTicketPostResponse,
};

#[cfg(feature = "server_registration")]
pub use session_join::with_named_session;

#[cfg(feature = "server_registration")]
mod session_join {
    use super::super::IdentityInterop::playfab_subsystem;
    use super::*;
    use crate::Chivalry2::Engine::Plugins::Online::OnlineSubsystem::{
        Interfaces::OnlineSessionInterface::IOnlineSession, OnlineSessionSettings::FNamedOnlineSession,
    };
    use crate::Chivalry2::Engine::ThreadSafeSharedPtr;

    const JOIN_HOST_STORAGE_LIMIT: usize = 256;

    /// Borrow a named PlayFab session while its session interface is retained.
    /// # Safety
    /// Native bindings must be ready; game-thread only. The PlayFab session
    /// interface must own its native FOnlineSessionInfoPlayFab specialization.
    pub unsafe fn with_named_session<T>(
        name: FName,
        read: impl FnOnce(&FNamedOnlineSession) -> Option<T>,
    ) -> Option<T> {
        let subsystem = unsafe { playfab_subsystem() }?;
        let mut session = ThreadSafeSharedPtr::default();
        unsafe { subsystem.as_ptr().GetSessionInterface(&mut session) };
        if session.object.is_null() {
            return None;
        }
        let named = unsafe { session.object.cast::<IOnlineSession>().GetNamedSession(name).as_ref() }?;
        read(named)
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

    impl JoinTicketDelegate {
        /// Clone only the verified session-join specialization through native CreateCopy.
        /// # Safety
        /// Live native delegate from GetPost_GetJoinTicket; game-thread only.
        pub unsafe fn copy_session_join(&self) -> Option<Self> {
            let expected = FOnlineSessionPlayFab::__UNCHAINED_TARGET_OnGetJoinTicket
                .binding()
                .entry_address()?;
            if unsafe { self.bound_program_counter() }? != expected.get() as u64 {
                return None;
            }
            unsafe { self.create_copy() }
        }

        /// # Safety
        /// A copy returned by copy_session_join; game-thread only.
        pub unsafe fn destination(&self) -> Option<(String, u16)> {
            let capture = unsafe { self.instance_ptr().cast::<SessionJoinCapture>().as_ref() }?;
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
            GetJoinTicketPostResponse::with_ticket(ticket, |response| unsafe { self.execute_if_safe(response) })
        }
    }
    const _: () = {
        assert!(std::mem::offset_of!(SessionJoinCapture, local_user) == 0x28);
        assert!(std::mem::offset_of!(SessionJoinCapture, host) == 0x48);
        assert!(std::mem::offset_of!(SessionJoinCapture, port) == 0x58);
    };
}
