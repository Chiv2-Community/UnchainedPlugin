//! Chivalry-specific TBIO operation response. The shipping PDB lists
//! `OpenAPIMerged/Public/OpenAPIClientApiOperations.h`; field offsets are binary-recovered.
use crate::Chivalry2::Engine::FString;

/// Opaque native response. Only the verified session-join consumer is supported.
#[unchained_macros_core::runtime_bindings]
#[repr(C)]
pub struct GetJoinTicketPostResponse {
    _opaque: [u8; 0],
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

impl GetJoinTicketPostResponse {
    /// Supply a borrowed field adapter only to the recovered OnGetJoinTicket consumer.
    pub(in crate::Chivalry2::Plugins::OnlineSubsystemPlayFab) fn with_ticket<R>(
        ticket: Option<&str>,
        read: impl FnOnce(*const Self) -> R,
    ) -> R {
        let fields = JoinTicketResultFields {
            _prefix: [0; 0x38],
            success: i32::from(ticket.is_some()),
            _content: [0; 0x3c],
            ticket: ticket.map(FString::from).unwrap_or_default(),
        };
        read((&fields as *const JoinTicketResultFields).cast())
    }
}

const _: () = {
    assert!(std::mem::offset_of!(JoinTicketResultFields, success) == 0x38);
    assert!(std::mem::offset_of!(JoinTicketResultFields, ticket) == 0x78);
};
