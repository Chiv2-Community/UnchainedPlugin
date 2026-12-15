//! Put `#[game_command(input(...))]` above `#[derive(clap::Parser)]` on the argument
//! struct, implement [`Command`], and register the handler in `features/events.rs`
//! or `features/discord.rs`. [`CommandHandler`] exposes it to the
//! [subscriber](crate::unchained::modules::command::CommandSubscriber) as an [`ErasedCommand`].
use std::marker::PhantomData;
use async_trait::async_trait;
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
            let allowed = self.sources.iter().map(ToString::to_string).collect::<Vec<_>>().join(" or ");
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
            .collect::<Vec<_>>().join("+")
    }
}

pub(crate) fn usage(prefix: &str, cmd: &clap::Command) -> String {
    let mut usage = format!("{prefix}{}", cmd.get_name());
    for arg in cmd.get_positionals() {
        usage.push_str(&format!(" <{}>", arg.get_id()));
    }
    usage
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

pub struct CommandHandler<T, Args>(T, PhantomData<Args>);

impl<T: Command<Args>, Args: CommandArgs> CommandHandler<T, Args> {
    pub fn new(command: T) -> Self {
        Self(command, PhantomData)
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
        let source_tag = if show_all { format!("[{}] ", self.declaration().source_label()) } else { String::new() };
        let role = match &self.declaration().rpc {
            Some(RpcRole::Required(role)) => format!("[{role}] "),
            Some(RpcRole::Inherit) => "[native role] ".into(),
            None if show_all || source == CommandSource::Discord => self.declaration().discord_role
                .map(|role| format!("[Discord: {role}] ")).unwrap_or_default(),
            None => String::new(),
        };
        let cmd = Args::command();
        let description = cmd.get_about().map(|about| about.to_string()).unwrap_or_default();
        format!("{} - {source_tag}{role}{description}", usage(prefix, &cmd))
    }

    async fn on_unauthorized(&self, request: &CommandRequest) -> Option<String> {
        self.0.on_unauthorized(request).await
    }

    async fn execute(&self, command: &CommandRequest) -> Result<(), CommandError> {
        self.declaration().authorize(command).map_err(CommandError::Rejected)?;
        let args = std::iter::once(&command.name).chain(&command.args);
        let parsed = Args::try_parse_from(args)
            .map_err(|error| CommandError::Rejected(RejectionReason::InvalidInput(error.to_string())))?;
        self.0.execute(parsed, command).await.map_err(CommandError::Failed)
    }
}
