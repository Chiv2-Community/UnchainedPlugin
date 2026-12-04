//! Player admission and connection lifecycle.

use crate::unchained::events::models::{GameEvent, Join, Leave};
use crate::unchained::features::events::EVENT_SYSTEM;
use crate::unchained::features::server_browser::limits::JOIN_OPTIONS_STORAGE_LIMIT;
use crate::unchained::tools::hook_globals::cli_args;
use crate::unchained::tools::hook_globals::globals;
use unchained_macros_core::{register_patch, Patch};
use unchained_sdk::Chivalry2::Engine::AController;
use unchained_sdk::Chivalry2::Engine::FString;
use unchained_sdk::Chivalry2::Engine::FStringCopyError;
use unchained_sdk::Chivalry2::Engine::FUniqueNetIdRepl;
use unchained_sdk::Chivalry2::Engine::PlayerFlags;
use unchained_sdk::Chivalry2::Engine::Runtime::Engine::Engine::GameEngine::AllowAlternateBackend;
use unchained_sdk::Chivalry2::Engine::{AGameModeBase, APlayerController, UNetConnection, UObjectType, UPlayer};
#[cfg(feature = "server_registration")]
use unchained_sdk::Chivalry2::Engine::ULocalPlayer;
use unchained_sdk::Chivalry2::TBL::ATBLGameMode;

#[register_patch(AllowAlternateBackend)]
static ALLOW_ALTERNATE_BACKEND: Patch = Patch::bytes(0x4D, &[0x90, 0xE9]);

#[unchained_macros_core::bind_func_detour(ATBLGameMode::PreLogin)]
pub(crate) unsafe fn pre_login_detour(
    this: *mut ATBLGameMode,
    options: *const FString,
    address: *const FString,
    unique_id: *const FUniqueNetIdRepl,
    error_message: *mut FString,
) {
    let options_string = unsafe { options.as_ref() }
        .and_then(|o| o.copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT).ok())
        .unwrap_or_default();
    strace!("Entering PreLogin: claimed_playfab_id={}", trace_account(&options_string));

    if !cli_args().no_validate_players {
        if let Err(reason) = unsafe { verify_admission(&options_string) } {
            swarn!("PreLogin admission rejected: {reason}");
            if let Some(error) = unsafe { error_message.as_mut() } {
                *error = FString::from(reason);
            }
            return;
        }
    }

    unsafe { this.PreLogin(options, address, unique_id, error_message) };
}

#[unchained_macros_core::bind_func_detour(AGameModeBase::Login)]
unsafe fn login_detour(
    mode: *mut AGameModeBase,
    player: *mut UPlayer,
    remote_role: u32,
    portal: *const FString,
    options: *const FString,
    unique_id: *const FUniqueNetIdRepl,
    error: *mut FString,
) -> *mut APlayerController {
    let network_player = unsafe { UNetConnection::from_ptr(player) }.is_some();
    #[cfg(feature = "server_registration")]
    let controller = if !cli_args().no_validate_players
        && !player.is_null()
        && unsafe { ULocalPlayer::from_ptr(player) }.is_none()
    {
        unsafe { super::validated_identity::authorize_login(mode, player, remote_role, portal, options, unique_id, error) }
    } else {
        unsafe { mode.Login(player, remote_role, portal, options, unique_id, error) }
    };
    #[cfg(not(feature = "server_registration"))]
    let controller = unsafe { mode.Login(player, remote_role, portal, options, unique_id, error) };

    if !controller.is_null()
        && !unsafe { error.as_ref() }.is_some_and(|value| !value.is_empty())
        && network_player
    {
        let display_name = resolve_player_name_from_controller(controller.cast())
            .ok()
            .flatten()
            .unwrap_or_else(|| "Unknown (login name unavailable)".to_string());
        sinfo!("Player '{}' joined", display_name);
        EVENT_SYSTEM
            .game_event_publisher
            .publish(GameEvent::JoinEvent(Join { name: display_name }));
    }
    controller
}

#[unchained_macros_core::bind_func_detour(ATBLGameMode::Logout)]
pub(crate) unsafe fn logout_detour(this: *mut ATBLGameMode, exiting_player: *mut AController) {
    let this_ptr = this;
    strace!(
        "Logout hook triggered this_ptr={:?}, exiting_player={:?}",
        this_ptr,
        exiting_player
    );

    if globals().world() == None {
        swarn!("globals.world is None; skipping leave event");
        return unsafe { this_ptr.Logout(exiting_player) };
    }

    let leave_name = match resolve_player_name_from_controller(exiting_player) {
        Ok(None) => {
            swarn!("Player is a bot; skipping leave event");
            return unsafe { this_ptr.Logout(exiting_player) };
        }
        Ok(Some(name)) => {
            sdebug!("Resolved logout player name '{}'", name);
            name
        }
        Err(error) => {
            swarn!("{}. Publishing placeholder LeaveEvent.", error.as_str());
            "Unknown (logout name unavailable)".to_string()
        }
    };

    unsafe {
        this_ptr.Logout(exiting_player);
    }

    sinfo!("Player '{}' left", leave_name);
    EVENT_SYSTEM
        .game_event_publisher
        .publish(GameEvent::LeaveEvent(Leave { name: leave_name }));
}

// PreLogin verifies; Login consumes the admission before publishing identity.
#[cfg(feature = "server_registration")]
unsafe fn verify_admission(options: &str) -> Result<(), &'static str> {
    use crate::unchained::features::auth::{JoinRequest, UPDATE_PLUGIN};
    let request = unsafe { JoinRequest::parse(options) }.ok_or(UPDATE_PLUGIN)?;
    unsafe { request.verify() }.map(|_| ())
}

#[cfg(not(feature = "server_registration"))]
unsafe fn verify_admission(_options: &str) -> Result<(), &'static str> {
    Err(crate::unchained::features::server_browser::AUTH_UNAVAILABLE)
}

pub(super) fn trace_account(options: &str) -> String {
    use crate::unchained::features::server_browser::limits::PLAYFAB_ID_CONTENT_LIMIT;
    use unchained_sdk::Chivalry2::Engine::UGameplayStatics;
    unsafe { UGameplayStatics::parse_option(FString::from(options), &FString::from("PlayFabId")) }
        .copy_to_string_bounded(PLAYFAB_ID_CONTENT_LIMIT + 1)
        .ok()
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap_or_else(|| "<unavailable>".into())
}

#[derive(Debug, Clone, Copy)]
enum PlayerNameResolutionError {
    NullController,
    NullPlayerState,
    PlayerNameCopyFailed(FStringCopyError),
    EmptyPlayerName,
}

impl PlayerNameResolutionError {
    fn as_str(self) -> &'static str {
        match self {
            Self::NullController => "Missing AController",
            Self::NullPlayerState => "Controller has no PlayerState",
            Self::PlayerNameCopyFailed(error) => error.as_str(),
            Self::EmptyPlayerName => "PlayerState name was empty",
        }
    }
}

fn resolve_player_name_from_controller(
    player: *mut AController,
) -> Result<Option<String>, PlayerNameResolutionError> {
    let controller = unsafe { player.as_ref() }.ok_or(PlayerNameResolutionError::NullController)?;

    let player_state = unsafe { controller.player_state.as_ref() }.ok_or(PlayerNameResolutionError::NullPlayerState)?;

    if player_state.player_flags.contains(PlayerFlags::IS_A_BOT) {
        return Ok(None);
    }

    let display_name = player_state
        .player_name_private
        .copy_to_string()
        .map_err(PlayerNameResolutionError::PlayerNameCopyFailed)?;

    if display_name.trim().is_empty() {
        Err(PlayerNameResolutionError::EmptyPlayerName)
    } else {
        Ok(Some(display_name))
    }
}
