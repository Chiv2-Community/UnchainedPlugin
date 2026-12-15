//! Put `#[game_command(input(...))]` above `#[derive(clap::Parser)]` on the argument
//! struct, implement [`Command`], and register the handler in `features/events.rs`
//! or `features/discord.rs`. [`CommandHandler`] exposes it to the
//! [subscriber](crate::unchained::modules::command::CommandSubscriber) as an [`ErasedCommand`].
use std::marker::PhantomData;
use std::sync::Mutex;
use async_trait::async_trait;
use clap::Parser;
use crate::unchained::events::models::{CommandRequest, CommandSource};

pub use crate::unchained::features::console_input::{route_console_line, ConsoleRoute};
#[cfg(feature = "cli_commands")]
pub use crate::unchained::features::console_input::spawn_cli_handler;

pub static NATIVE_COMMAND_QUEUE: Mutex<Vec<String>> = Mutex::new(Vec::new());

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

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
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

    fn labels(self, emoji: bool) -> impl Iterator<Item = &'static str> {
        self.allowed()
            .filter(move |source| !(self.console && *source == CommandSource::ServerConsole))
            .map(move |source| match (source, emoji) {
                (CommandSource::ServerConsole, false) => "Server Console",
                (CommandSource::ClientConsole, false) => "Console",
                (CommandSource::ClientConsole, true) => "🖳",
                (CommandSource::ServerConsole, true) => "🖥",
                (CommandSource::GameChat, false) => "Game",
                (CommandSource::GameChat, true) => "🎮",
                (CommandSource::Discord, false) => "Discord",
                (CommandSource::Discord, true) => "💬",
            })
    }

    fn tag(self, emoji: bool) -> String {
        if self == Self::ALL {
            return if emoji { "🌐" } else { "[Global]" }.into();
        }
        let labels: Vec<_> = self.labels(emoji).collect();
        if emoji { labels.concat() } else { format!("[{}]", labels.join("+")) }
    }

    pub fn legend(self, emoji: bool) -> String {
        let description = match self.labels(false).collect::<Vec<_>>().as_slice() {
            _ if self == Self::ALL => "Executable from anywhere".to_owned(),
            [single] => format!("{single} Only"),
            labels => labels.join(" or "),
        };
        format!("{}-{description}", self.tag(emoji))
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
pub trait Command<Args: Parser + Send + Sync>: Send + Sync {
    const GROUP: &'static str = "General";
    async fn execute(&self, args: Args, command: &CommandRequest);
    async fn on_tick(&self) {}
}

#[async_trait]
pub trait ErasedCommand: Send + Sync {
    fn group(&self) -> &'static str;
    fn sources(&self) -> CommandSources;
    fn declaration(&self) -> Option<&'static CommandDeclaration>;
    fn help(&self, show_emojis: bool, show_key: bool) -> String;
    async fn execute(&self, command: &CommandRequest) -> Result<(), String>;
    async fn on_tick(&self);
}

pub struct CommandHandler<T, Args> {
    command: T,
    declaration: Option<&'static CommandDeclaration>,
    _phantom: PhantomData<Args>,
}

impl<T, Args> CommandHandler<T, Args>
where
    T: Command<Args>,
    Args: Parser + Send + Sync + 'static,
{
    pub fn new(command: T) -> Self {
        Self {
            command,
            declaration: inventory::iter::<CommandDeclaration>.into_iter()
                .find(|d| (d.args)() == std::any::TypeId::of::<Args>()),
            _phantom: PhantomData,
        }
    }
}

#[async_trait]
impl<T, Args> ErasedCommand for CommandHandler<T, Args>
where
    T: Command<Args>,
    Args: Parser + Send + Sync,
{
    fn group(&self) -> &'static str {
        T::GROUP
    }

    fn declaration(&self) -> Option<&'static CommandDeclaration> {
        self.declaration
    }

    fn sources(&self) -> CommandSources {
        self.declaration.map_or(CommandSources::ALL, |d| d.sources)
    }

    fn help(&self, show_emojis: bool, show_key: bool) -> String {
        let source_tag = if show_key { self.sources().tag(show_emojis) } else { String::new() };

        let role = match self.declaration.and_then(|d| d.rpc.as_ref()) {
            Some(RpcRole::Required(role)) => format!("[{role}]"),
            Some(RpcRole::Inherit) => "[native role]".into(),
            None => String::new(),
        };
        let cmd = Args::command();
        let description = cmd.get_about().map(|about| about.to_string()).unwrap_or_default();
        format!("`{}` - {source_tag}{role} *{description}*", usage("!", &cmd))
    }

    async fn execute(&self, command: &CommandRequest) -> Result<(), String> {
        let args = std::iter::once(&command.name).chain(&command.args);
        let parsed = Args::try_parse_from(args).map_err(|error| error.to_string())?;
        self.command.execute(parsed, command).await;
        Ok(())
    }

    async fn on_tick(&self) {
        self.command.on_tick().await;
    }
}
