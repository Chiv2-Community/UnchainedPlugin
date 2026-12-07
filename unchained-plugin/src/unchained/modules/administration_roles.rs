//! Role command dispatch and authorization.
use super::administration::RoleCommand;
use crate::unchained::features::{
    administration::permissions::{self, Permissions},
    tokio_runtime::TOKIO_RUNTIME,
};
use clap::Parser;

pub(crate) enum RoleActor {
    #[cfg(any(feature = "cli_commands", feature = "rcon_commands", test))]
    ServerConsole,
    VerifiedPlayer(String),
}

impl RoleCommand {
    pub(crate) fn authorized(&self, grants: &Permissions, actor: &RoleActor) -> bool {
        match actor {
            #[cfg(any(feature = "cli_commands", feature = "rcon_commands", test))]
            RoleActor::ServerConsole => true,
            RoleActor::VerifiedPlayer(id) => self
                .required_role()
                .is_some_and(|role| grants.effective_roles(id).contains(role)),
        }
    }

    pub(crate) fn apply(self, grants: &mut Permissions, actor: &RoleActor) -> Result<(), String> {
        if !self.authorized(grants, actor) {
            return Err(format!(
                "This command requires the {} role",
                self.required_role().unwrap_or("declared")
            ));
        }
        match self {
            Self::Add { role, playfabid } => grants.set_role(&playfabid, &role, true),
            Self::Remove { role, playfabid } => grants.set_role(&playfabid, &role, false),
        }
    }
}

/// Resolve the caller from verified player state, never from chat text.
pub(crate) fn handle_chat(message: &str, verified_account: impl FnOnce() -> Option<String>) -> bool {
    let Some(line) = message.strip_prefix('!').filter(|line| is_role_command(line)) else {
        return false;
    };
    if let Some(actor) = verified_account() {
        dispatch(line, RoleActor::VerifiedPlayer(actor));
    }
    true
}

#[cfg(any(feature = "cli_commands", feature = "rcon_commands"))]
pub(crate) fn handle_server_console(line: &str) -> bool {
    if !is_role_command(line) {
        return false;
    }
    dispatch(line, RoleActor::ServerConsole);
    true
}

fn is_role_command(line: &str) -> bool {
    line.split_whitespace().next().is_some_and(RoleCommand::recognizes)
}

fn dispatch(line: &str, actor: RoleActor) {
    let command = shlex::split(line)
        .and_then(|args| RoleCommand::try_parse_from(std::iter::once("roles".to_owned()).chain(args)).ok());
    let Some(command) = command else { return };
    if !permissions::snapshot().is_some_and(|grants| command.authorized(&grants, &actor)) {
        return;
    }
    // Bound outstanding updates without stalling the game thread.
    static QUEUE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(16);
    if let Ok(permit) = QUEUE.try_acquire() {
        TOKIO_RUNTIME.spawn_blocking(move || {
            let _permit = permit;
            if let Err(error) = permissions::edit(|grants| command.apply(grants, &actor)) {
                swarn!("Role update failed: {error}");
            } else {
                sinfo!("Permissions file updated");
            }
        });
    }
}
