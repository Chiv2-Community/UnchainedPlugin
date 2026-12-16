//! Put `#[game_command(input(...))]` above `#[derive(clap::Parser)]` on the argument
//! struct, implement [`Command`], and register the handler in `features/events.rs`
//! or `features/discord.rs`. [`CommandHandler`] exposes it to the
//! [subscriber](crate::unchained::modules::command::CommandSubscriber) as an [`ErasedCommand`].
use std::{fmt::Write, marker::PhantomData, sync::OnceLock};
use async_trait::async_trait;
use itertools::Itertools;
use crate::unchained::events::models::{ActorIdentity, CommandRequest, RejectionReason};

pub use crate::unchained::runtime_modifications::unchained_integration::game_thread::queue_native_command;

mod declaration;
pub use declaration::*;

pub type CommandResult = Result<(), String>;

#[derive(Debug)]
pub enum CommandError {
    Rejected(RejectionReason),
    Failed(String),
}

impl CommandDeclaration {
    pub(crate) fn has_grant(&self, request: &CommandRequest) -> bool {
        match (request.source, &request.actor.identity) {
            (CommandSource::Discord, ActorIdentity::DiscordUser { roles, .. }) => {
                let required = match self.rpc {
                    Some(RpcRole::Inherit) => return false,
                    Some(RpcRole::Required(role)) => Some(role),
                    None => self.discord_role,
                };
                required.is_none_or(|role| roles.iter().any(|r| r == role))
            }
            (CommandSource::Discord, _) => false,
            (_, ActorIdentity::AuthorizedRpcPlayer { command_type, .. }) => {
                self.rpc.is_some() && self.command_type == *command_type
            }
            (CommandSource::ServerConsole, ActorIdentity::ServerConsole) => true,
            _ => self.rpc.is_none(),
        }
    }

    fn authorize(&self, request: &CommandRequest) -> Result<(), RejectionReason> {
        if !self.has_grant(request) {
            return Err(RejectionReason::Unauthorized("Missing command grant".into()));
        }
        if !self.sources.contains(&request.source) {
            let allowed = self.sources.iter().format(" or ");
            return Err(RejectionReason::Unauthorized(format!(
                "Command '{}' must be executed from {}, but request source was {}", request.name, allowed, request.source
            )));
        }
        Ok(())
    }

    fn source_label(&self) -> String {
        if self.sources == CommandSource::ALL {
            return "Global".into();
        }
        self.sources.iter()
            .filter_map(|source| match source {
                CommandSource::ServerConsole if self.sources.contains(&CommandSource::ClientConsole) => None,
                CommandSource::ServerConsole => Some("Server Console"),
                CommandSource::ClientConsole => Some("Console"),
                CommandSource::GameChat => Some("Game"),
                CommandSource::Discord => Some("Discord"),
            })
            .join("+")
    }
}

pub(crate) fn help_parts(cmd: &clap::Command) -> (String, String) {
    let mut line = cmd.get_name().to_owned();
    for arg in cmd.get_positionals() {
        write!(line, " <{}>", arg.get_id()).unwrap();
    }
    (line, cmd.get_about().map(ToString::to_string).unwrap_or_default())
}

#[async_trait]
pub trait Command<Args: CommandArgs>: Send + Sync {
    const GROUP: &'static str = "General";
    /// Called after denial, before any argument parsing or execution. Return `None` for silence.
    async fn on_unauthorized(&self, request: &CommandRequest) -> Option<String> {
        Some(format!("You are not authorized to use '{}'.", request.name))
    }
    async fn execute(&self, args: Args, command: &CommandRequest) -> CommandResult;
}

#[async_trait]
pub trait ErasedCommand: Send + Sync {
    fn group(&self) -> &'static str;
    fn declaration(&self) -> &'static CommandDeclaration;
    fn help(&self, source: CommandSource, show_all: bool) -> String;
    async fn on_unauthorized(&self, request: &CommandRequest) -> Option<String>;
    async fn execute(&self, command: &CommandRequest) -> Result<(), CommandError>;
}

pub struct CommandHandler<T, Args> {
    command: T,
    help: OnceLock<(String, String)>,
    args: PhantomData<Args>,
}

impl<T: Command<Args>, Args: CommandArgs> CommandHandler<T, Args> {
    pub fn new(command: T) -> Self {
        Self { command, help: OnceLock::new(), args: PhantomData }
    }
}

#[async_trait]
impl<T, Args> ErasedCommand for CommandHandler<T, Args>
where
    T: Command<Args>,
    Args: CommandArgs,
{
    fn group(&self) -> &'static str {
        T::GROUP
    }

    fn declaration(&self) -> &'static CommandDeclaration {
        &Args::DECLARATION
    }

    fn help(&self, source: CommandSource, show_all: bool) -> String {
        let prefix = if source.is_console() { "" } else { "!" };
        let declaration = self.declaration();
        let (usage, about) = self.help.get_or_init(|| help_parts(&Args::command()));
        let mut line = format!("{prefix}{usage} - ");
        if show_all {
            write!(line, "[{}] ", declaration.source_label()).unwrap();
        }
        match (&declaration.rpc, declaration.discord_role) {
            (Some(RpcRole::Required(role)), _) => write!(line, "[{role}] ").unwrap(),
            (Some(RpcRole::Inherit), _) => line.push_str("[native role] "),
            (None, Some(role)) if show_all || source == CommandSource::Discord => {
                write!(line, "[Discord: {role}] ").unwrap();
            }
            _ => {}
        }
        line.push_str(about);
        line
    }

    async fn on_unauthorized(&self, request: &CommandRequest) -> Option<String> {
        self.command.on_unauthorized(request).await
    }

    async fn execute(&self, command: &CommandRequest) -> Result<(), CommandError> {
        self.declaration().authorize(command).map_err(CommandError::Rejected)?;
        let args = std::iter::once(&command.name).chain(&command.args);
        let parsed = Args::try_parse_from(args)
            .map_err(|error| CommandError::Rejected(RejectionReason::InvalidInput(error.to_string())))?;
        self.command.execute(parsed, command).await.map_err(CommandError::Failed)
    }
}
