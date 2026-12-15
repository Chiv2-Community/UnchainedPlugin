//! Put `#[game_command(input(...))]` above `#[derive(clap::Parser)]` on the argument
//! struct, implement [`Command`], and register the handler in `features/events.rs`
//! or `features/discord.rs`. [`CommandHandler`] exposes it to the
//! [subscriber](crate::unchained::modules::command::CommandSubscriber) as an [`ErasedCommand`].
use std::marker::PhantomData;
use async_trait::async_trait;
use clap::Parser;
use crate::unchained::events::models::{CommandRequest, CommandSource};

pub use crate::unchained::runtime_modifications::unchained_integration::game_thread::queue_native_command;

/// Routing metadata emitted by `#[game_command]`.
#[derive(Debug)]
pub struct CommandDeclaration {
    pub name: fn() -> String,
    pub args: fn() -> std::any::TypeId,
    pub sources: CommandSources,
    /// `None` is local execution. Every RPC has a server-side role policy.
    pub rpc: Option<RpcRole>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RpcRole {
    /// Use the native validator's requirement for the original command.
    Inherit,
    Required(&'static str),
}

inventory::collect!(CommandDeclaration);

pub trait CommandArgs: Parser + Send + Sync + 'static {
    const DECLARATION: CommandDeclaration;
}

pub type CommandResult = Result<(), String>;

#[derive(Debug)]
pub enum CommandError {
    Rejected(String),
    Failed(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CommandSources {
    pub console: bool,
    pub server_console: bool,
    pub chat: bool,
    pub discord: bool,
}

impl CommandSources {
    const ALL: Self = Self { console: true, server_console: true, chat: true, discord: true };

    pub fn accepts(&self, source: &CommandSource) -> bool {
        match source {
            CommandSource::ServerConsole => self.server_console,
            CommandSource::ClientConsole => self.console,
            CommandSource::GameChat => self.chat,
            CommandSource::Discord => self.discord,
        }
    }

    pub fn allowed(self) -> impl Iterator<Item = CommandSource> {
        [CommandSource::ServerConsole, CommandSource::ClientConsole, CommandSource::GameChat, CommandSource::Discord]
            .into_iter().filter(move |source| self.accepts(source))
    }

    fn label(self) -> String {
        if self == Self::ALL {
            return "Global".into();
        }
        self.allowed()
            .filter(|source| !(self.console && *source == CommandSource::ServerConsole))
            .map(|source| match source {
                CommandSource::ServerConsole => "Server Console",
                CommandSource::ClientConsole => "Console",
                CommandSource::GameChat => "Game",
                CommandSource::Discord => "Discord",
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
    async fn execute(&self, args: Args, command: &CommandRequest) -> CommandResult;
}

#[async_trait]
pub trait ErasedCommand: Send + Sync {
    fn group(&self) -> &'static str;
    fn declaration(&self) -> &'static CommandDeclaration;
    fn sources(&self) -> CommandSources { self.declaration().sources }
    fn help(&self, source: CommandSource, show_all: bool) -> String;
    async fn execute(&self, command: &CommandRequest) -> Result<(), CommandError>;
}

pub struct CommandHandler<T, Args> {
    command: T,
    _phantom: PhantomData<Args>,
}

impl<T: Command<Args>, Args: CommandArgs> CommandHandler<T, Args> {
    pub fn new(command: T) -> Self {
        Self {
            command,
            _phantom: PhantomData,
        }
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
        let source_tag = if show_all { format!("[{}] ", self.sources().label()) } else { String::new() };
        let role = match &self.declaration().rpc {
            Some(RpcRole::Required(role)) => format!("[{role}] "),
            Some(RpcRole::Inherit) => "[native role] ".into(),
            None => String::new(),
        };
        let cmd = Args::command();
        let description = cmd.get_about().map(|about| about.to_string()).unwrap_or_default();
        format!("{} - {source_tag}{role}{description}", usage(prefix, &cmd))
    }

    async fn execute(&self, command: &CommandRequest) -> Result<(), CommandError> {
        let args = std::iter::once(&command.name).chain(&command.args);
        let parsed = Args::try_parse_from(args).map_err(|error| CommandError::Rejected(error.to_string()))?;
        self.command.execute(parsed, command).await.map_err(CommandError::Failed)
    }
}
