//! Put `#[game_command(input(...))]` above `#[derive(clap::Parser)]` on the argument
//! struct, implement [`Command`], and register the handler in `features/events.rs`
//! or `features/discord.rs`. [`CommandHandler`] exposes it to the
//! [subscriber](crate::unchained::modules::command::CommandSubscriber) as an [`ErasedCommand`].
use std::marker::PhantomData;
use async_trait::async_trait;
use crate::unchained::events::models::{CommandRequest, RejectionReason};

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
        let args = std::iter::once(&command.name).chain(&command.args);
        let parsed = Args::try_parse_from(args)
            .map_err(|error| CommandError::Rejected(RejectionReason::InvalidInput(error.to_string())))?;
        self.0.execute(parsed, command).await.map_err(CommandError::Failed)
    }
}
