//! Client console forwarding and server-side dispatch of declared commands.
use crate::unchained::features::administration::command_permissions::CommandPermissions;
use crate::unchained::{
    events::models::{ActorIdentity, CommandActor, CommandRejected, CommandRequest, CommandSource, GameEvent},
    features::events::EVENT_SYSTEM,
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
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
    let Some(d) = CommandPermissions::get()
        .and_then(|p| p.server_permission(line))
        .and_then(|p| p.declaration)
    else {
        return false;
    };
    if !d.sources.console || !valid_rpc_line(line) {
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
    if !EVENT_SYSTEM.command_subscriber.declaration(&request.name).is_some_and(|d| d.rpc.is_some()) {
        return GameEvent::CommandRequestEvent(request);
    };
    let controller = player.base.base.base.owner.cast::<ATBLPlayerController>();
    let verdict = if unsafe { ATBLPlayerController::command_player_state(controller) }
        .is_some_and(|state| std::ptr::eq(state, player))
    {
        unsafe { authorize(controller, line, &request) }
    } else {
        Err("Chat sender does not match the invoking player")
    };
    player_event(request, verdict)
}

unsafe fn authorize(
    controller: *mut ATBLPlayerController,
    line: &str,
    request: &CommandRequest,
) -> Result<std::any::TypeId, &'static str> {
    let expected = EVENT_SYSTEM.command_subscriber.declaration(&request.name).ok_or("Command handler unavailable")?;
    let permissions = CommandPermissions::get().ok_or("Server role index unavailable")?;
    let permission = unsafe { permissions.authorize(controller, line, &request.source) }?;
    let declaration = permission.declaration.ok_or("No plugin role declaration")?;
    if (declaration.args)() != (expected.args)() {
        return Err("Server role lookup selected a different command");
    }
    Ok((declaration.args)())
}

fn player_event(mut request: CommandRequest, verdict: Result<std::any::TypeId, &'static str>) -> GameEvent {
    match verdict {
        Ok(command_type) => {
            let ActorIdentity::GamePlayer { player_id, .. } = request.actor.identity else {
                unreachable!("only player requests enter RPC authorization");
            };
            request.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id, command_type };
            GameEvent::CommandRequestEvent(request)
        }
        Err(reason) => {
            swarn!("Command '{}' rejected: {reason}", request.name);
            GameEvent::CommandRejectedEvent(CommandRejected { request, rejection_reason: reason.into() })
        }
    }
}

pub(crate) unsafe fn dispatch_player(
    controller: *mut ATBLPlayerController,
    line: &str,
) {
    if !valid_rpc_line(line) {
        swarn!("Rejected invalid RPC command line");
        return;
    }
    let Some(command) = parse_command(line) else {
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
    let actor = CommandActor {
        identity: ActorIdentity::GamePlayer {
            player_id: player.base.player_id as u64,
            display_name: display_name.clone(),
        },
        display_name,
    };
    let request = command.into_request(actor, CommandSource::ClientConsole);
    let verdict = unsafe { authorize(controller, line, &request) };
    EVENT_SYSTEM.game_event_publisher.publish(player_event(request, verdict));
}

#[cfg(test)]
#[test]
fn console_verdict_preserves_arguments_and_only_grants_the_selected_handler() {
    use crate::unchained::{modules::say::SayArgs, test_utils::mock_actor};
    let request = parse_command("SaY \"Mixed Case\"").unwrap()
        .into_request(mock_actor("Player"), CommandSource::ClientConsole);
    let GameEvent::CommandRejectedEvent(denied) = player_event(request.clone(), Err("Denied")) else {
        panic!("expected rejection");
    };
    assert_eq!(denied.rejection_reason, "Denied");
    assert!(matches!(denied.request.actor.identity, ActorIdentity::GamePlayer { .. }));
    let expected = std::any::TypeId::of::<SayArgs>();
    let GameEvent::CommandRequestEvent(granted) = player_event(request, Ok(expected)) else {
        panic!("expected authorized request");
    };
    assert_eq!(granted.raw_args, "\"Mixed Case\"");
    assert!(matches!(granted.actor.identity, ActorIdentity::AuthorizedRpcPlayer { player_id: 123, command_type } if command_type == expected));
}

unsafe fn send(line: &str) -> Result<(), String> {
    let world = globals().world().ok_or("no active world")?;
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    unsafe { ATBLPlayerController::from_ptr(controller) }.ok_or("no local player controller")?;
    unsafe { ATBLPlayerController::ServerAdminCmd(controller.cast(), &FString::from(line)) };
    Ok(())
}
