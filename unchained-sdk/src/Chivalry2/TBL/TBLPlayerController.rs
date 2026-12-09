//! Native source: <https://github.com/Chiv2-Community/ArgonSDK/blob/main/Source/TBL/Public/TBLPlayerController.h>.
//! Native owner: TBL/Source/TBL/TBLPlayerController.h.

use crate::Chivalry2::Engine::FPrimaryAssetId;
use crate::Chivalry2::Engine::FString;
use crate::Chivalry2::Engine::FText;
#[cfg(feature = "server_registration")]
use crate::Chivalry2::Engine::FUniqueNetIdRepl;
use crate::Chivalry2::Engine::TSubclassOfAInventoryItem;
use crate::Chivalry2::Engine::TSubclassOfATBLCharacter;
use crate::Chivalry2::Engine::TSubclassOfULoadoutSelection;
use crate::Chivalry2::TBL::ATBLPlayerState;
use crate::Chivalry2::TBL::FOwnershipResponse;
use crate::PlatformType;
use binary_bloodhound::BinaryMatcher;
use patternsleuth::MemoryTrait;
use std::os::raw::c_void;

// Native senders load their registered FName before dispatching through ProcessEvent.
macro_rules! rpc_sender {
    ($name:literal, $prefix:expr) => {{
        BinaryMatcher::capture_patterns([
            "41 B8 01 00 00 00 48 8D 15 [ ?? ?? ?? ?? ] 48 8D 0D [ ?? ?? ?? ?? ] E9 ?? ?? ?? ??",
        ])?
        .with_context()
        .try_map_filter(|(ctx, node)| {
            let name = ctx.image().memory.read_wstring(node.captures[0].rip4()?)?;
            if name != $name {
                return Ok(None);
            }
            Ok(Some(node.captures[1].rip4()?))
        })
        .try_flat_map(|node| {
            let cache = *node.value;
            Ok(
                BinaryMatcher::capture_patterns(["48 8B 15 [ ?? ?? ?? ?? ]"])?.try_map_filter(move |reference| {
                    Ok((reference.captures[0].rip4()? == cache).then_some(reference.captures[0].address - 3))
                }),
            )
        })
        .root_functions()
        .addresses()
        .with_context()
        .try_map_filter(|(ctx, node)| {
            let prefix = ctx.image().memory.array::<3>(*node.value)?;
            Ok((prefix == $prefix).then_some(*node.value))
        })
        .ensure_one()
    }};
}

define_custom_resolver!(
    ATBLPlayerController__ServerSubmitIdToken,
    rpc_sender!("ServerSubmitIdToken", [0x4c, 0x8b, 0xdc])
);
define_custom_resolver!(
    ATBLPlayerController__ServerSetPlatformOSSUniqueId,
    rpc_sender!("ServerSetPlatformOSSUniqueId", [0x48, 0x89, 0x5c])
);
define_custom_resolver!(
    ATBLPlayerController__ServerToggleAutospawn,
    rpc_sender!("ServerToggleAutospawn", [0x48, 0x89, 0x5c])
);
define_custom_resolver!(
    ATBLPlayerController__ClientReceiveChat,
    rpc_sender!("ClientReceiveChat", [0x4c, 0x8b, 0xdc])
);
define_custom_resolver!(
    ATBLPlayerController__ClientReceiveLocalizedChat,
    rpc_sender!("ClientReceiveLocalizedChat", [0x48, 0x89, 0x5c])
);

// The reflected exec wrapper tail-jumps to ListPlayers; Kismet recovery rejects external tail branches.
define_pattern_resolver!(ATBLPlayerController__ListPlayers, [
    "48 8B C4 55 48 8D 68 A1 48 81 EC F0 00 00 00 48 89 58 F0 48 89 70 E8 48 89 78 E0 33 FF 4C 89 60 D8 4C 89 70 C8 4C 8B F1 48 8B 01 89 7D 67 FF 90 50 01 00 00"
]);

// Methods to enable customization / loadout on custom servers

define_pattern_resolver!(ATBLPlayerController__GetOwnershipFromPlayerControllerAndState, {
    PlatformType::EGS: [
        "40 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 B0 FD",
        "40 55 53 56 57 41 54 41 55 41 56 41 57 48 8d ac 24 38 fd",
    ],
    PlatformType::STEAM: [
        "40 55 56 41 54 41 55 41 56 41 57 48 8D AC 24 B8",
        "40 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 B0 FD", // EGS 2.11.4
        "40 55 53 56 57 41 54 41 55 41 56 41 57 48 8d ac 24 38 fd",
        ], // STEAM
    PlatformType::OTHER: ["40 55 53 56 57 41 54 41 55 41 56 41 57 48 8d ac 24 38 fd"]
});

define_pattern_resolver!(ATBLPlayerController__ConditionalInitializeCustomizationOnServer, {
    PlatformType::EGS: [
        "48 89 54 24 10 53 56 57 41 54 48 83 EC 78 48 8B 99 60 02 00 00 48 8B F2 0F B6",
        "41 54 48 81 EC 80 00 00 00 80 B9 F8 00 00 00 03 4C 8B E1 ?? ?? ?? ?? ?? ?? 80 B9 20 13 00 00 00 ?? ?? ?? ?? ?? ?? 80 B9 21",
    ],
    PlatformType::STEAM: [
        "48 89 54 24 10 53 ?? 57 41 54 48 83 EC 78",
        "41 54 48 81 EC 80 00 00 00 80 B9 F8 00 00 00 03 4C 8B E1 ?? ?? ?? ?? ?? ?? 80 B9 20 13 00 00 00 ?? ?? ?? ?? ?? ?? 80 B9 21",
    ],
    // From Sigga
    // Did the function change?
    PlatformType::OTHER: ["41 54 48 81 EC 80 00 00 00 80 B9 F8 00 00 00 03 4C 8B E1 ?? ?? ?? ?? ?? ?? 80 B9 20 13 00 00 00 ?? ?? ?? ?? ?? ?? 80 B9 21"],
});

unsafe impl crate::Chivalry2::Engine::UObjectType for ATBLPlayerController {
    const CLASS_NAME: &'static str = "TBLPlayerController";
}

#[unchained_macros_core::runtime_bindings]
#[rust_ctables::cpp_struct]
#[derive(Debug)]
pub struct ATBLPlayerController {
    #[inherit]
    pub base: crate::Chivalry2::Engine::APlayerController,
    _private: [u8; 0x1070],
    pub bOnlineInventoryInitialized: bool,
    pub bPlayerCustomizationReceived: bool,
}

#[unchained_macros_core::runtime_bindings]
impl ATBLPlayerController {
    /// Native reflected RPC wrapper, not its server implementation. The FString
    /// is borrowed and copied by the wrapper before ProcessEvent dispatch.
    /// Confirmed at current Steam/EGS entry 0x141c65310; absent from the old SDK header.
    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(ATBLPlayerController__ServerSubmitIdToken)]
    pub unsafe fn ServerSubmitIdToken(self: *mut Self, token: *const FString) {}
    /// # Safety
    /// Call on the game thread with a live controller.
    #[unchained_macros_core::bind_resolved_func(ATBLPlayerController__ListPlayers)]
    pub unsafe fn ListPlayers(self: *mut Self) {}

    #[unchained_macros_core::bind_resolved_func(ATBLPlayerController__GetOwnershipFromPlayerControllerAndState)]
    pub unsafe fn GetOwnershipFromPlayerControllerAndState(
        result: *mut FOwnershipResponse,
        PlayerController: *mut ATBLPlayerController,
        PlayerState: *mut ATBLPlayerState,
        AssetIdToCheck: *mut FPrimaryAssetId,
        BaseOnly: bool,
    ) -> *mut FOwnershipResponse {
    }
}

#[unchained_macros_kismet::kismet_runtime_bindings("/Script/TBL.TBLPlayerController")]
impl ATBLPlayerController {
    pub unsafe fn CanUseLoadoutItem(
        self: *mut Self,
        result: *mut FOwnershipResponse,
        InLoadOutSelection: *mut TSubclassOfULoadoutSelection,
        InItem: *mut TSubclassOfAInventoryItem,
    ) -> *mut FOwnershipResponse {
    }

    pub unsafe fn CanUseCharacter(
        self: *mut Self,
        result: *mut FOwnershipResponse,
        CharacterSubclass: *mut TSubclassOfATBLCharacter,
    ) -> *mut FOwnershipResponse {
    }
}

#[unchained_macros_core::runtime_bindings]
impl ATBLPlayerController {
    // The extra legacy player_state argument is not established by the native signature.
    #[unchained_macros_core::bind_resolved_func(ATBLPlayerController__ConditionalInitializeCustomizationOnServer)]
    pub unsafe fn ConditionalInitializeCustomizationOnServer(self: *mut Self, player_state: *mut c_void) -> c_void {}
}

#[unchained_macros_kismet::kismet_runtime_bindings("/Script/TBL.TBLPlayerController")]
impl ATBLPlayerController {
    #[cfg(feature = "server_registration")]
    #[kismet_rpc]
    #[bind_resolved_func(ATBLPlayerController__ServerSetPlatformOSSUniqueId)]
    pub unsafe fn ServerSetPlatformOSSUniqueId(self: *mut Self, id: *const FUniqueNetIdRepl) {}

    /// Reliable server RPC: the server validates the client's autospawn request before applying it.
    #[kismet_rpc(with_validation = true)]
    #[bind_resolved_func(ATBLPlayerController__ServerToggleAutospawn)]
    pub unsafe fn ServerToggleAutospawn(self: *mut Self, enabled: bool, leave_current_wave: bool) {}

    /// # ClientReceiveChat
    /// Sends a chat message from the server to this controller’s owning client.
    ///
    /// # ClientReceiveChat_Implementation
    /// Adds the message to the client's chat overlay.
    #[kismet_rpc]
    #[bind_resolved_func(ATBLPlayerController__ClientReceiveChat)]
    pub unsafe fn ClientReceiveChat(
        self: *mut Self,
        sender: *mut ATBLPlayerState,
        message: *const FString,
        chat_type: u32,
        is_sender_dev: bool,
        override_color: u32,
    ) {
    }

    #[kismet_rpc]
    #[bind_resolved_func(ATBLPlayerController__ClientReceiveLocalizedChat)]
    pub unsafe fn ClientReceiveLocalizedChat(self: *mut Self, message: *const FText, channel: u32) {}
}
