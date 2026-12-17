//! Client console forwarding and server-side dispatch of declared commands.
use crate::unchained::features::administration::command_permissions::{admin_command, CommandPermissions, RequiredPermission};
use crate::unchained::{
    events::models::{ActorIdentity, CommandActor, CommandRequest, CommandSource, GameEvent, RejectionReason, RolePrincipal},
    features::events::EVENT_SYSTEM,
    modules::administration::AccountBanCommand,
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    runtime_modifications::hosting::permissions::principal,
    tools::{
        command_parser::{parse_command, valid_rpc_line},
        hook_globals::globals,
    },
};
use unchained_sdk::Chivalry2::{
    Engine::{FString, UGameplayStatics, UObjectType},
    TBL::{ATBLPlayerController, ATBLPlayerState},
};

pub(crate) fn try_forward_console(line: &str) -> bool {
    let Some(permission) = CommandPermissions::get().and_then(|p| p.server_permission(line)) else {
        return false;
    };
    let allowed = match permission.declaration {
        Some(command) => command.sources.contains(&CommandSource::ClientConsole),
        None if AccountBanCommand::split_rpc(line).is_some() => true,
        None => return false,
    };
    if !allowed || !valid_rpc_line(line) {
        swarn!("Command cannot be sent from the client console");
        return true;
    }
    let line = line.to_owned();
    run_on_game_thread(move || {
        if let Err(error) = unsafe { send(&line) } {
            swarn!("ServerAdminCmd: {error}");
        }
    });
    true
}

/// The chat hook already parsed the authoritative player's message.
pub(crate) fn handle_chat(player: &ATBLPlayerState, line: &str, request: CommandRequest) -> GameEvent {
    let Some(expected) = EVENT_SYSTEM.command_subscriber.declaration(&request.name).filter(|d| d.rpc.is_some()) else {
        return GameEvent::CommandRequestEvent(request);
    };
    let Some(controller) = (unsafe { super::native_chat::player_controller(player) }) else {
        return request.rejected(RejectionReason::Unauthorized("Chat sender does not match the invoking player".into()));
    };
    let verdict = CommandPermissions::resolve_rpc(line).and_then(|permission| unsafe {
        permission.authorize_plugin(controller, line, expected, request.source)
    });
    player_event(request, verdict, principal(player))
}

fn player_event(mut request: CommandRequest, verdict: Result<std::any::TypeId, &'static str>, principal: Option<RolePrincipal>) -> GameEvent {
    match verdict {
        Ok(command_type) => {
            let ActorIdentity::GamePlayer { player_id, .. } = request.actor.identity else {
                unreachable!("only player requests enter RPC authorization");
            };
            request.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id, command_type, principal };
            GameEvent::CommandRequestEvent(request)
        }
        Err(reason) => request.rejected(RejectionReason::Unauthorized(reason.into())),
    }
}

pub(crate) unsafe fn dispatch_player(
    controller: *mut ATBLPlayerController,
    line: &str,
    permission: RequiredPermission,
) {
    let Some(command) = parse_command(admin_command(line).unwrap_or(line)) else {
        swarn!("Rejected malformed RPC command");
        return;
    };
    let Some(player) = (unsafe { ATBLPlayerController::command_player_state(controller) }) else {
        swarn!("Rejected RPC command without player state");
        return;
    };
    let Ok(display_name) = player.base.player_name_private.copy_to_string() else {
        swarn!("Rejected RPC command without player name");
        return;
    };
    let actor = CommandActor::player(player.base.player_id as u64, display_name);
    let request = command.into_request(actor, CommandSource::ClientConsole);
    let verdict = EVENT_SYSTEM.command_subscriber.declaration(&request.name)
        .ok_or("Command handler unavailable")
        .and_then(|expected| unsafe { permission.authorize_plugin(controller, line, expected, request.source) });
    EVENT_SYSTEM.game_event_publisher.publish(player_event(request, verdict, principal(player)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::{modules::say::SayArgs, test_utils::mock_actor};

    fn request() -> CommandRequest {
        parse_command("SaY \"Mixed Case\"").unwrap()
            .into_request(mock_actor("Player"), CommandSource::ClientConsole)
    }

    #[test]
    fn denial_keeps_the_unprivileged_player() {
        let GameEvent::CommandRejectedEvent(denied) = player_event(request(), Err("Denied"), None) else {
            panic!("expected rejection");
        };
        assert!(matches!(denied.rejection_reason, RejectionReason::Unauthorized(reason) if reason == "Denied"));
        assert!(matches!(denied.request.actor.identity, ActorIdentity::GamePlayer { player_id: 123 }));
    }

    #[test]
    fn grant_keeps_the_original_arguments_and_binds_the_handler() {
        let expected = std::any::TypeId::of::<SayArgs>();
        let event = player_event(request(), Ok(expected), Some(RolePrincipal::LocalHost));
        let GameEvent::CommandRequestEvent(granted) = event else {
            panic!("expected authorized request");
        };
        assert_eq!(granted.raw_args, "\"Mixed Case\"");
        assert!(matches!(granted.actor.identity, ActorIdentity::AuthorizedRpcPlayer {
            player_id: 123, command_type, principal: Some(RolePrincipal::LocalHost)
        } if command_type == expected));
    }
}

unsafe fn send(line: &str) -> Result<(), String> {
    let world = globals().world().ok_or("no active world")?;
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    unsafe { ATBLPlayerController::from_ptr(controller) }.ok_or("no local player controller")?;
    unsafe { ATBLPlayerController::ServerAdminCmd(controller.cast(), &FString::from(line)) };
    Ok(())
}
