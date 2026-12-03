//! Player admission, bans, and connection lifecycle.

use crate::unchained::events::models::{GameEvent, Join, Leave};
use crate::unchained::features::events::EVENT_SYSTEM;
#[cfg(feature = "server_registration")]
use crate::unchained::features::server_browser::http;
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

    if !cli_args().no_validate_players && unsafe { verify_admission(&options_string) }.is_none() {
        if let Some(error) = unsafe { error_message.as_mut() } {
            *error = FString::from("A valid signed browser admission is required.");
        }
        return;
    }

    unsafe { this.PreLogin(options, address, unique_id, error_message) };
    if unsafe { error_message.as_ref() }.is_some_and(|error| !error.is_empty()) {
        return;
    }

    #[cfg(feature = "server_registration")]
    if !cli_args().no_validate_players {
        let peer = unsafe { address.as_ref() }.and_then(|s| s.copy_to_string_bounded(128).ok());
        let result = peer.as_deref().and_then(check_peer_ban);
        let reason = match result {
            Some(false) => None,
            Some(true) => Some("You are banned from this server."),
            None => Some("Unable to check the server banlist. Please retry."),
        };
        if let Some(reason) = reason {
            swarn!("Rejecting join: {reason}");
            if let Some(error) = unsafe { error_message.as_mut() } {
                *error = FString::from(reason);
            }
            return;
        }
    }
    let display_name = resolve_player_display_name(&options_string);
    sinfo!("Player '{}' joined", display_name);
    EVENT_SYSTEM
        .game_event_publisher
        .publish(GameEvent::JoinEvent(Join { name: display_name }));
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

    let leave_name = match resolve_leave_name_from_controller(exiting_player) {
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
unsafe fn verify_admission(options: &str) -> Option<()> {
    use crate::unchained::features::auth::JoinRequest;
    let request = unsafe { JoinRequest::parse(options) }?;
    unsafe { request.verify() }.ok()?;
    Some(())
}

#[cfg(not(feature = "server_registration"))]
unsafe fn verify_admission(_options: &str) -> Option<()> {
    None
}

fn resolve_player_display_name(options: &str) -> String {
    use unchained_sdk::Chivalry2::Engine::UGameplayStatics;
    let lookup = |key: &str| {
        unsafe { UGameplayStatics::parse_option(FString::from(options), &FString::from(key)) }
            .copy_to_string_bounded(JOIN_OPTIONS_STORAGE_LIMIT)
            .ok()
            .filter(|value| !value.is_empty())
    };
    lookup("Name")
        .or_else(|| lookup("PlayFabId"))
        .unwrap_or_else(|| "Error: Player name and identifier unknown".to_string())
}

#[cfg(feature = "server_registration")]
fn check_peer_ban(addr: &str) -> Option<bool> {
    use std::net::{IpAddr, SocketAddr};
    let ip = addr.parse::<IpAddr>().ok().or_else(|| addr.parse::<SocketAddr>().ok().map(|peer| peer.ip()))?;
    std::panic::catch_unwind(|| {
        http::check_banned_sync(http::client(), &ip.to_string(), crate::unchained::features::tokio_runtime::TOKIO_RUNTIME.handle())
    }).ok().flatten()
}

#[derive(Debug, Clone, Copy)]
enum LeaveNameResolutionError {
    NullController,
    NullPlayerState,
    PlayerNameCopyFailed(FStringCopyError),
    EmptyPlayerName,
}

impl LeaveNameResolutionError {
    fn as_str(self) -> &'static str {
        match self {
            LeaveNameResolutionError::NullController => "Logout received null AController pointer",
            LeaveNameResolutionError::NullPlayerState => "Logout controller had null PlayerState pointer",
            LeaveNameResolutionError::PlayerNameCopyFailed(error) => error.as_str(),
            LeaveNameResolutionError::EmptyPlayerName => "Logout PlayerState name was empty",
        }
    }
}

fn resolve_leave_name_from_controller(
    exiting_player: *mut AController,
) -> Result<Option<String>, LeaveNameResolutionError> {
    let controller = unsafe { exiting_player.as_ref() }.ok_or(LeaveNameResolutionError::NullController)?;

    let player_state = unsafe { controller.player_state.as_ref() }.ok_or(LeaveNameResolutionError::NullPlayerState)?;

    if player_state.player_flags.contains(PlayerFlags::IS_A_BOT) {
        return Ok(None);
    }

    let display_name = player_state
        .player_name_private
        .copy_to_string()
        .map_err(LeaveNameResolutionError::PlayerNameCopyFailed)?;

    if display_name.trim().is_empty() {
        Err(LeaveNameResolutionError::EmptyPlayerName)
    } else {
        Ok(Some(display_name))
    }
}
