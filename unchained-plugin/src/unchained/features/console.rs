//! Server-side dispatch of declared commands.
use crate::unchained::features::administration::command_permissions::CommandPermissions;
use crate::unchained::{
    commands::CommandDeclaration,
    events::models::{
        ActorIdentity, ActorPermissions, CommandActor, CommandRequest, CommandSource, GameEvent, PermissionFlags,
    },
    features::events::EVENT_SYSTEM,
    tools::{command_parser::parse_command, hook_globals::cli_args},
};
use unchained_sdk::Chivalry2::TBL::{ATBLPlayerController, ATBLPlayerState};

/// Chat already traveled to the server through the game's chat RPC. Only the
/// authoritative copy may dispatch it; recipients must never forward other players' messages.
pub(crate) fn handle_chat(player: &ATBLPlayerState, line: &str, authority: bool) -> bool {
    let Some(permissions) = CommandPermissions::get() else {
        return false;
    };
    let Some(d) = permissions.server_permission(line).and_then(|p| p.declaration) else {
        return false;
    };
    if authority && cli_args().is_server() {
        let controller = player.base.base.base.owner.cast::<ATBLPlayerController>();
        if unsafe { ATBLPlayerController::command_player_state(controller) }
            .is_some_and(|state| std::ptr::eq(state, player))
        {
            unsafe {
                permissions.execute_if_authorized(controller, line, CommandSource::GameChat, |_| {
                    publish(controller, line, d, CommandSource::GameChat);
                });
            }
        }
    }
    true
}

pub(crate) unsafe fn publish(
    controller: *mut ATBLPlayerController,
    line: &str,
    d: &CommandDeclaration,
    source: CommandSource,
) {
    let Some((name, args, raw_args)) = parse_command(line) else {
        return;
    };
    let Some(player) = (unsafe { ATBLPlayerController::command_player_state(controller) }) else {
        return;
    };
    let Ok(display_name) = player.base.player_name_private.copy_to_string() else {
        return;
    };
    let mut flags = PermissionFlags::USER;
    for group in player.online_account.access_groups.as_slice() {
        if let Ok(group) = group.copy_to_string() {
            if group.eq_ignore_ascii_case("admin") {
                flags |= PermissionFlags::ADMIN
            }
            if group.eq_ignore_ascii_case("moderator") {
                flags |= PermissionFlags::MODERATOR
            }
        }
    }
    EVENT_SYSTEM
        .game_event_publisher
        .publish(GameEvent::CommandRequestEvent(CommandRequest {
            name,
            args,
            raw_args,
            source,
            actor: CommandActor {
                identity: ActorIdentity::AuthorizedRpcPlayer {
                    player_id: player.base.player_id as u64,
                    command_type: (d.args)(),
                },
                permissions: ActorPermissions { flags },
                display_name,
            },
        }));
}
