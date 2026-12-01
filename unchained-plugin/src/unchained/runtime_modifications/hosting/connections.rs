//! Player admission, bans, and connection lifecycle.

use unchained_sdk::Chivalry2::Engine::AController;
use unchained_sdk::Chivalry2::Engine::FString;
use unchained_sdk::Chivalry2::Engine::FStringCopyError;
use unchained_sdk::Chivalry2::Engine::FUniqueNetIdRepl;
use unchained_sdk::Chivalry2::Engine::PlayerFlags;
use unchained_sdk::Chivalry2::TBL::ATBLGameMode;
use unchained_sdk::Chivalry2::Engine::Runtime::Engine::Engine::GameEngine::AllowAlternateBackend;
use crate::unchained::events::models::{GameEvent, Join, Leave};
use crate::unchained::features::events::EVENT_SYSTEM;
#[cfg(feature = "server_registration")]
use crate::unchained::features::server_browser::http;
use crate::unchained::tools::hook_globals::cli_args;
use crate::unchained::tools::hook_globals::globals;
use unchained_macros_core::{register_patch, Patch};

#[unchained_macros_core::bind_func_detour(ATBLGameMode::PreLogin)]
pub(crate) unsafe fn pre_login_detour(
    this: *mut ATBLGameMode,
    options: *const FString,
    address: *const FString,
    unique_id: *const FUniqueNetIdRepl,
    error_message: *mut FString,
) {
    let this_ptr = this;
    let options_string = unsafe { options.as_ref() }
        .filter(|o| !(cli_args().require_signed_admission || cli_args().validated_player_identity) || o.len() <= 16 * 1024 + 1)
        .and_then(|o| o.copy_to_string().ok())
        .unwrap_or_else(|| "<empty-string>".to_string());

    if cli_args().require_signed_admission || cli_args().validated_player_identity {
        #[cfg(feature = "server_registration")]
        let accepted = if cli_args().validated_player_identity {
            // Verify against cached keys/lease now; consume only at completion.
            let claims = globals().registration.lock().ok().and_then(|registration| {
                registration.as_ref()?.verify_admission_options(&options_string).ok()
            });
            match claims {
                Some(claims) => match unsafe { super::session_bans::is_banned(this, &claims.sub) } {
                    Some(false) => true,
                    Some(true) => {
                        if let Some(error) = unsafe { error_message.as_mut() } {
                            *error = FString::from("You are banned from this server.");
                        }
                        return;
                    }
                    None => false,
                },
                None => false,
            }
        } else {
            globals().registration.lock().ok().is_some_and(|registration| {
                registration.as_ref().is_some_and(|r| r.accepts(&options_string))
            })
        };
        #[cfg(not(feature = "server_registration"))]
        let accepted = false;
        if !accepted {
            // Native PreLogin supplies this output by reference.
            if let Some(error) = unsafe { error_message.as_mut() } {
                *error = FString::from("A valid signed browser admission is required.");
            }
            return;
        }
    }

    if !cfg!(feature = "server_registration")
        || !cli_args().use_backend_banlist
        || address.is_null()
    {
        let result = unsafe { this_ptr.PreLogin(options, address, unique_id, error_message) };
        if !error_message.is_null() && !(*error_message).is_empty() {
            return result;
        }

        let display_name = resolve_player_display_name(&options_string);
        sinfo!(
            "Player '{}' joined (backend banlist disabled)",
            display_name
        );
        EVENT_SYSTEM
            .game_event_publisher
            .publish(GameEvent::JoinEvent(Join { name: display_name }));
        return result;
    }

    #[cfg(feature = "server_registration")]
    let addr_string = unsafe { (*address).to_string() };
    sinfo!("User joining");

    let original_result = unsafe { this_ptr.PreLogin(options, address, unique_id, error_message) };

    unsafe {
        if !error_message.is_null() && !(*error_message).is_empty() {
            return original_result;
        }
    }

    #[cfg(feature = "server_registration")]
    if is_user_banned(&addr_string) {
        let msg = "You are banned from this server.";
        let wide_msg: Vec<u16> = msg.encode_utf16().collect();

        unsafe {
            if error_message.is_null() {
                swarn!(
                    "Ban check returned banned for {}, but error_message was null",
                    addr_string
                );
                return original_result;
            }

            error_message.AppendChars(
                wide_msg.as_ptr(),
                i32::try_from(wide_msg.len()).expect("Login error message too long"),
            );
        }
        #[cfg(feature = "verbose_hooks")]
        swarn!("User banned!");
        return original_result;
    }
    let display_name = resolve_player_display_name(&options_string);
    sinfo!("Player '{}' joined", display_name);
    EVENT_SYSTEM
        .game_event_publisher
        .publish(GameEvent::JoinEvent(Join { name: display_name }));

    original_result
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

#[register_patch(AllowAlternateBackend)]
static ALLOW_ALTERNATE_BACKEND: Patch = Patch::bytes(0x4D, &[0x90, 0xE9]);

/// Extracts a value from UE4 options strings of the form `?Key1=Val1?Key2=Val2`.
fn extract_option_value<'a>(options: &'a str, key: &str) -> Option<&'a str> {
    let search = format!("?{}=", key);
    let start = options.find(&search)? + search.len();
    let rest = &options[start..];
    let end = rest.find('?').unwrap_or(rest.len());
    let value = &rest[..end];
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn resolve_player_display_name(options: &str) -> String {
    extract_option_value(options, "Name")
        .or_else(|| extract_option_value(options, "PlayFabId"))
        .map(String::from)
        .unwrap_or_else(|| "Error: Player name and identifier unknown".to_string())
}

#[cfg(feature = "server_registration")]
fn is_user_banned(addr: &str) -> bool {
    sinfo!("Checking Unchained ban status for player");
    let response = std::panic::catch_unwind(|| {
        http::check_banned_sync(
            http::client(),
            addr,
            crate::unchained::features::tokio_runtime::TOKIO_RUNTIME.handle(),
        )
    })
    .ok()
    .flatten();
    match response {
        Some(banned) => banned,
        None => {
            swarn!("Ban check failed");
            false
        }
    }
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
            LeaveNameResolutionError::NullPlayerState => {
                "Logout controller had null PlayerState pointer"
            }
            LeaveNameResolutionError::PlayerNameCopyFailed(error) => error.as_str(),
            LeaveNameResolutionError::EmptyPlayerName => "Logout PlayerState name was empty",
        }
    }
}

fn resolve_leave_name_from_controller(
    exiting_player: *mut AController,
) -> Result<Option<String>, LeaveNameResolutionError> {
    let controller =
        unsafe { exiting_player.as_ref() }.ok_or(LeaveNameResolutionError::NullController)?;

    let player_state = unsafe { controller.player_state.as_ref() }
        .ok_or(LeaveNameResolutionError::NullPlayerState)?;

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
