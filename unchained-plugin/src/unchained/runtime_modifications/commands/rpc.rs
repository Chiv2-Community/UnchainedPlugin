//! Dispatch declared commands through the game's reliable ServerAdminCmd RPC.
use crate::unchained::{
    commands::{rpc_declaration, CommandDeclaration, RpcRole},
    events::models::{
        ActorIdentity, ActorPermissions, CommandActor, CommandRequest, CommandSource, GameEvent, PermissionFlags,
    },
    features::events::EVENT_SYSTEM,
    runtime_modifications::unchained_integration::game_thread::run_on_game_thread,
    tools::{
        command_parser::parse_command,
        hook_globals::{cli_args, globals},
    },
};
use unchained_sdk::Chivalry2::{
    Engine::{EFunctionFlags, FString, UClass, UGameplayStatics, UObject, UObjectType},
    TBL::{ATBLPlayerController, ATBLPlayerState},
};

const MAX_UNITS: usize = 8192;

thread_local! {
    // Only extend the lookup for the exact command being validated on this thread.
    static REQUIRED_ROLE: std::cell::Cell<Option<(*const FString, &'static str)>> = const { std::cell::Cell::new(None) };
}

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::LookupAdminCommandRole, || cli_args().is_server())]
unsafe fn lookup_role(command: *const FString, role: *mut FString, special: *mut bool) -> bool {
    if let Some((expected, required)) = REQUIRED_ROLE.get() {
        if command == expected {
            let (Some(role), Some(special)) = (unsafe { role.as_mut() }, unsafe { special.as_mut() }) else {
                return false;
            };
            *role = FString::from(required);
            *special = false; // Native result for an ordinary required access group.
            REQUIRED_ROLE.set(None);
            return true;
        }
    }
    unsafe { ATBLPlayerController::LookupAdminCommandRole(command, role, special) }
}

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerAdminCmd_Validate, || cli_args().is_server())]
unsafe fn validate(controller: *mut ATBLPlayerController, command: *const FString) -> bool {
    let Some(line) = (unsafe { command.as_ref() }).and_then(|s| s.copy_to_string().ok()) else {
        return false;
    };
    match declaration(&line) {
        Some(d) => valid_line(&line) && unsafe { authorize(controller, command, d, &CommandSource::ClientConsole) },
        None => unsafe { controller.ServerAdminCmd_Validate(command) },
    }
}

#[unchained_macros_core::bind_func_detour(ATBLPlayerController::ServerAdminCmd_Implementation, || cli_args().is_server())]
unsafe fn dispatch(controller: *mut ATBLPlayerController, command: *const FString) {
    let Some(line) = (unsafe { command.as_ref() }).and_then(|s| s.copy_to_string().ok()) else {
        return;
    };
    if let Some(d) = declaration(&line) {
        if valid_line(&line) {
            unsafe { publish(controller, command, &line, d, CommandSource::ClientConsole) };
        }
        return;
    }
    if !cli_args().no_validate_players {
        if let Some((name, args)) = crate::unchained::modules::administration::AccountBanCommand::split_rpc(&line) {
            if valid_line(&line) && unsafe { controller.ServerAdminCmd_Validate(command) } {
                let result = crate::unchained::modules::administration::AccountBanCommand::parse_rpc_args(args, name)
                    .and_then(|ban| unsafe { ban.execute(&(*controller).base, name) });
                match result {
                    Ok(()) => sinfo!("{name}: shared ban-list update queued"),
                    Err(error) => swarn!("{name}: {error}"),
                }
            }
            return;
        }
    }
    unsafe { controller.ServerAdminCmd_Implementation(command) };
}

pub(crate) fn try_forward_console(line: &str) -> bool {
    let Some(d) = declaration(line) else { return false };
    if !d.sources.console || !valid_line(line) {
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

/// Chat already traveled to the server through the game's chat RPC. Only the
/// authoritative copy may dispatch it; recipients must never forward other players' messages.
pub(crate) fn handle_chat(player: &ATBLPlayerState, line: &str, authority: bool) -> bool {
    let Some(d) = declaration(line) else { return false };
    if authority && cli_args().is_server() && valid_line(line) {
        let controller = player.base.base.base.owner.cast::<ATBLPlayerController>();
        if unsafe { player_state(controller) }.is_some_and(|state| std::ptr::eq(state, player)) {
            let command = FString::from(line);
            unsafe { publish(controller, &command, line, d, CommandSource::GameChat) };
        }
    }
    true
}

fn declaration(line: &str) -> Option<&'static CommandDeclaration> {
    line.split_whitespace().next().and_then(rpc_declaration)
}

fn valid_line(line: &str) -> bool {
    !line.contains(['\0', '\r', '\n']) && line.encode_utf16().count() < MAX_UNITS
}

unsafe fn send(line: &str) -> Result<(), &'static str> {
    let world = globals().world().ok_or("no active world")?;
    let controller = unsafe { UGameplayStatics::GetPlayerController(world.cast(), 0) };
    unsafe { ATBLPlayerController::from_ptr(controller) }.ok_or("no local player controller")?;
    let object = controller.cast::<UObject>();
    let class = unsafe { (*object).uobject_base_utility.uobject_base.class_private };
    let function = unsafe { UClass::find_function(class, "ServerAdminCmd") }.ok_or("RPC unavailable")?;
    let metadata = unsafe { &*function };
    if !metadata
        .function_flags
        .contains(EFunctionFlags::FUNC_Net | EFunctionFlags::FUNC_NetServer)
        || metadata.num_parms != 1
        || usize::from(metadata.parms_size) != size_of::<FString>()
    {
        return Err("unexpected RPC signature");
    }
    let mut params = FString::from(line);
    unsafe { object.ProcessEvent(function.cast_mut(), (&raw mut params).cast()) };
    Ok(())
}

unsafe fn player_state<'a>(controller: *mut ATBLPlayerController) -> Option<&'a ATBLPlayerState> {
    let controller = unsafe { ATBLPlayerController::from_ptr(controller) }?;
    unsafe { ATBLPlayerState::from_ptr(controller.base.base.player_state) }
}

unsafe fn authorize(
    controller: *mut ATBLPlayerController,
    command: *const FString,
    d: &CommandDeclaration,
    source: &CommandSource,
) -> bool {
    if cli_args().no_validate_players || !d.sources.accepts(source) || unsafe { player_state(controller) }.is_none() {
        return false;
    }
    let validate = || unsafe { controller.ServerAdminCmd_Validate(command) };
    match d.rpc.as_ref() {
        Some(RpcRole::Inherit) => validate(),
        Some(RpcRole::Required(role)) => validate_with_role(command, role, validate),
        None => false,
    }
}

fn validate_with_role(command: *const FString, role: &'static str, validate: impl FnOnce() -> bool) -> bool {
    struct Restore(Option<(*const FString, &'static str)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            REQUIRED_ROLE.set(self.0);
        }
    }
    let _restore = Restore(REQUIRED_ROLE.replace(Some((command, role))));
    let allowed = validate();
    // If the lookup wasn't reached or its detour wasn't installed, the game did
    // not evaluate the declared role. Never accept that verdict for an override.
    REQUIRED_ROLE.get().is_none() && allowed
}

unsafe fn publish(
    controller: *mut ATBLPlayerController,
    command: *const FString,
    line: &str,
    d: &CommandDeclaration,
    source: CommandSource,
) {
    // Recheck on execution: the implementation is callable directly as well as by the RPC thunk.
    if !unsafe { authorize(controller, command, d, &source) } {
        return;
    }
    let Some((name, args, raw_args)) = parse_command(line) else {
        return;
    };
    let Some(player) = (unsafe { player_state(controller) }) else {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_role_requires_a_lookup_and_the_native_validators_approval() {
        let line = FString::default();
        assert!(!validate_with_role(&line, "moderator", || true));
        for verdict in [false, true] {
            assert_eq!(
                validate_with_role(&line, "moderator", || {
                    assert_eq!(REQUIRED_ROLE.take(), Some((&raw const line, "moderator")));
                    verdict
                }),
                verdict
            );
            assert!(REQUIRED_ROLE.get().is_none());
        }
    }
}
