//! Host role edits dispatched by the shared command framework.
use crate::unchained::{
    commands::{Command, CommandResult},
    events::models::{ActorIdentity, CommandRequest, RolePrincipal},
    features::{
        administration::permissions::{self, Permissions},
        tokio_runtime::TOKIO_RUNTIME,
    },
};
use async_trait::async_trait;
use clap::Parser;
use unchained_plugin_proc_macros::game_command;

static QUEUE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);

#[game_command(input(chat, console), role = "superadmin", name = "add-role", about = "Grant a role to a PlayFab account")]
#[derive(Parser)]
pub(crate) struct AddRoleArgs {
    role: String,
    playfabid: String,
}

#[game_command(input(chat, console), role = "superadmin", name = "remove-role", about = "Remove a role from a PlayFab account")]
#[derive(Parser)]
pub(crate) struct RemoveRoleArgs {
    role: String,
    playfabid: String,
}

pub(crate) struct AddRole;
pub(crate) struct RemoveRole;

#[async_trait]
impl Command<AddRoleArgs> for AddRole {
    async fn execute(&self, args: AddRoleArgs, request: &CommandRequest) -> CommandResult {
        queue_edit(request, args.playfabid, args.role, true)
    }
}

#[async_trait]
impl Command<RemoveRoleArgs> for RemoveRole {
    async fn execute(&self, args: RemoveRoleArgs, request: &CommandRequest) -> CommandResult {
        queue_edit(request, args.playfabid, args.role, false)
    }
}

pub(crate) fn is_role_command(name: &str) -> bool {
    name.eq_ignore_ascii_case("add-role") || name.eq_ignore_ascii_case("remove-role")
}

/// Recheck under the file lock: another edit may have revoked the actor since RPC validation.
pub(crate) fn apply_edit(
    grants: &mut Permissions,
    actor: Option<&RolePrincipal>,
    target: &str,
    role: &str,
    add: bool,
) -> Result<(), String> {
    if actor.is_some_and(|principal| !grants.roles_for(principal).contains("superadmin")) {
        return Err("Role updates require superadmin".into());
    }
    grants.set_role(target, role, add)
}

fn queue_edit(request: &CommandRequest, target: String, role: String, add: bool) -> CommandResult {
    let actor = match &request.actor.identity {
        ActorIdentity::ServerConsole => None,
        ActorIdentity::AuthorizedRpcPlayer { principal: Some(actor), .. } => Some(actor.clone()),
        _ => return Err("Role updates require a verified player or the host".into()),
    };
    let permit = QUEUE.try_acquire().map_err(|_| "Role update queue is full")?;
    TOKIO_RUNTIME.spawn_blocking(move || {
        let _permit = permit;
        if let Err(error) = permissions::edit(|grants| apply_edit(grants, actor.as_ref(), &target, &role, add)) {
            swarn!("Role update failed: {error}");
        } else {
            sinfo!("Permissions file updated");
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::commands::{CommandHandler, ErasedCommand, RpcRole};

    #[test]
    fn both_commands_require_superadmin_and_accept_chat_and_console() {
        use crate::unchained::commands::CommandSource::*;
        let add = CommandHandler::new(AddRole);
        let remove = CommandHandler::new(RemoveRole);
        for handler in [&add as &dyn ErasedCommand, &remove] {
            let declaration = handler.declaration();
            assert_eq!(declaration.rpc, Some(RpcRole::Required("superadmin")));
            for source in [GameChat, ClientConsole, ServerConsole] {
                assert!(declaration.sources.contains(&source));
            }
            assert!(!declaration.sources.contains(&Discord));
        }
    }
}
