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

define_pattern_resolver!(ATBLPlayerController__ServerAdminCmd_Implementation, [
    "40 55 53 41 54 41 57 48 8D AC 24 18 FF FF FF 48 81 EC E8 01 00 00 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 C0 00 00 00"
]);
// The reflected RPC thunk calls a vtable validator that tail-jumps here.
#[cfg(feature = "server_registration")]
define_pattern_resolver!(
    ATBLPlayerController__ServerAdminCmd_Validate,
    ["48 8B C4 48 89 58 10 48 89 68 18 48 89 70 20 57 48 83 EC 40 48 8B EA 4C 8D 40 08 33 F6 48 8D 50 E8"]
);

// First direct call in ServerAdminCmd_Validate on the Steam and EGS shipping builds.
#[cfg(feature = "server_registration")]
define_pattern_resolver!(
    ATBLPlayerController__LookupAdminCommandRole,
    ["48 8B C4 55 48 8D 68 A1 48 81 EC 00 01 00 00 83 79 08 00 4C 89 60 E0 4C 8B E2"]
);

// The client RPC wrapper dispatches through the controller's ProcessEvent
// override; intercepting UObject::ProcessEvent is too late to prevent sending.
// Resolve its FName cache from the registered name, then the wrapper reference.
define_custom_resolver!(ATBLPlayerController__ServerSubmitIdToken, {
    BinaryMatcher::capture_patterns([
        "41 B8 01 00 00 00 48 8D 15 [ ?? ?? ?? ?? ] 48 8D 0D [ ?? ?? ?? ?? ] E9 ?? ?? ?? ??",
    ])?
    .with_context()
    .try_map_filter(|(ctx, node)| {
        let name = ctx.image().memory.read_wstring(node.captures[0].rip4()?)?;
        if name != "ServerSubmitIdToken" {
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
        Ok((prefix == [0x4c, 0x8b, 0xdc]).then_some(*node.value))
    })
    .ensure_one()
});
define_pattern_resolver!(ATBLPlayerController__ServerSetPlatformOSSUniqueId_Implementation, [
    "48 89 5C 24 08 57 48 83 EC 20 48 8B 99 60 02 00 00 48 8B FA 48 85 DB 74 2F E8 ?? ?? ?? ?? 48 8B 4B 10 4C 8D 40 30"
]);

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
    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(ATBLPlayerController__ServerAdminCmd_Implementation)]
    pub unsafe fn ServerAdminCmd_Implementation(self: *mut Self, command: *const FString) {}

    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(ATBLPlayerController__ServerAdminCmd_Validate)]
    pub unsafe fn ServerAdminCmd_Validate(self: *mut Self, command: *const FString) -> bool {}

    /// Native lookup helper used by ServerAdminCmd_Validate; descriptive name (not reflected).
    /// Receives the full command, an initialized output FString and a separate native policy flag.
    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(ATBLPlayerController__LookupAdminCommandRole)]
    pub unsafe fn LookupAdminCommandRole(command: *const FString, role: *mut FString, special: *mut bool) -> bool {}

    #[cfg(feature = "server_registration")]
    #[unchained_macros_core::bind_resolved_func(ATBLPlayerController__ServerSetPlatformOSSUniqueId_Implementation)]
    pub unsafe fn ServerSetPlatformOSSUniqueId_Implementation(self: *mut Self, id: *const FUniqueNetIdRepl) {}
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
    #[kismet_virtual(0x1248)]
    pub unsafe fn ClientReceiveChat_Implementation(
        self: *mut Self,
        sender: *mut ATBLPlayerState,
        message: *const FString,
        chat_type: u32,
        is_sender_dev: bool,
        override_color: u32,
    ) {
    }

    #[kismet_virtual(0x1240)]
    pub unsafe fn ClientReceiveLocalizedChat_Implementation(self: *mut Self, message: *const FText, channel: u32) {}
}

#[cfg(feature = "server_registration")]
impl ATBLPlayerController {
    /// Send the reflected RPC through ProcessEvent on the owning controller.
    /// # Safety
    /// Call on the game thread with a live local TBL player controller.
    pub unsafe fn ServerAdminCmd(self: *mut Self, mut command: FString) -> Result<(), String> {
        use crate::Chivalry2::Engine::{EFunctionFlags, UObject};
        let function =
            unsafe { crate::blueprints::find_function("/Script/TBL.TBLPlayerController", "ServerAdminCmd")? };
        let metadata = unsafe { &*function };
        if !metadata
            .function_flags
            .contains(EFunctionFlags::FUNC_Net | EFunctionFlags::FUNC_NetServer)
            || metadata.num_parms != 1
            || usize::from(metadata.parms_size) != size_of::<FString>()
        {
            return Err("unexpected ServerAdminCmd RPC signature".into());
        }
        unsafe {
            self.cast::<UObject>()
                .ProcessEvent(function.cast_mut(), (&raw mut command).cast())
        };
        Ok(())
    }

    /// # Safety
    /// Read on the game thread; the returned borrow cannot outlive the native player state.
    pub unsafe fn command_player_state<'a>(controller: *mut Self) -> Option<&'a ATBLPlayerState> {
        use crate::Chivalry2::Engine::UObjectType;
        let controller = unsafe { Self::from_ptr(controller) }?;
        unsafe { ATBLPlayerState::from_ptr(controller.base.base.player_state) }
    }
}
