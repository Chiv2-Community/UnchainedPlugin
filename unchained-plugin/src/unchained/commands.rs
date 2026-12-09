//! The command system provides a trait-based approach to defining and handling game commands.
//!
//! # Architecture
//!
//! - [`Command<Args>`]: The primary trait for defining a new command with specific arguments.
//!   It leverages [`clap`] for argument parsing and provides hooks for execution, ticks, and events.
//! - [`ErasedCommand`]: A type-erased version of the `Command` trait, allowing different commands
//!   to be stored and managed in a single collection.
//! - [`CommandHandler`]: A wrapper that bridges the gap between `Command<Args>` and `ErasedCommand`.
//!
//! # Adding New Commands
//!
//! To add a new command to the project:
//! 1. Define a struct for your command arguments and derive [`clap::Parser`] and [`clap::CommandFactory`].
//! 2. Define a struct for your command and implement `Command<MyCommandArgs>` for it.
//! 3. Register your command in the appropriate place:
//!    - **Always active**: Register in `src/features/events.rs` within `initialize_subscribers`.
//!    - **Discord only**: Register in `src/features/discord.rs` if it should only be active with Discord.
//!
//! # Registration & Execution
//!
//! Commands are registered to a [`CommandSubscriber`], which is defined in `src/modules/command.rs`.
//! The `CommandSubscriber` is initialized in `src/features/events.rs` and subscribed to the
//! central game event bus to listen for [`CommandRequest`](crate::unchained::events::models::CommandRequest) events.
use std::marker::PhantomData;
use async_trait::async_trait;
use clap::{CommandFactory, Parser};
use crate::unchained::events::models::{CommandRequest, CommandSource, GameEvent, PermissionFlags};

pub type CommandResult = anyhow::Result<()>;

// Preserve the existing public console API for callers outside the plugin.
pub use crate::unchained::features::console_input::{route_console_line, ConsoleRoute, NATIVE_COMMAND_QUEUE};
#[cfg(feature = "cli_commands")]
pub use crate::unchained::features::console_input::spawn_cli_handler;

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

    fn from_required(source: Option<CommandSource>) -> Self {
        let Some(source) = source else { return Self::ALL };
        Self {
            console: source == CommandSource::ClientConsole,
            server_console: source == CommandSource::ServerConsole,
            chat: source == CommandSource::GameChat,
            discord: source == CommandSource::Discord,
        }
    }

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

#[async_trait]
pub trait Command<Args: Parser + CommandFactory + Send + Sync>: Send + Sync {
    fn name(&self) -> String {
        Args::command().get_name().to_string()
    }
    fn description(&self) -> String {
        Args::command().get_about().map(|a| a.to_string()).unwrap_or_default()
    }
    fn usage(&self) -> String {
        let cmd = Args::command();
        let name = cmd.get_name();
        let mut usage = format!("!{}", name);
        for arg in cmd.get_positionals() {
            usage.push_str(&format!(" <{}>", arg.get_id()));
        }
        usage
    }
    fn group(&self) -> String {
        "General".to_string()
    }
    fn required_permissions(&self) -> PermissionFlags { PermissionFlags::USER }
    fn required_source(&self) -> Option<CommandSource> {
        None
    }

    async fn execute(&self, args: Args, command: &CommandRequest);
    async fn on_tick(&self) {}
    async fn on_event(&self, _event: &GameEvent) {}
}

#[async_trait]
pub trait ErasedCommand: Send + Sync {
    fn name(&self) -> String;
    fn description(&self) -> String;
    fn usage(&self) -> String;
    fn group(&self) -> String;
    fn sources(&self) -> CommandSources;
    fn declaration(&self) -> Option<&'static CommandDeclaration>;
    fn handler_permissions(&self) -> PermissionFlags;
    fn required_permissions(&self) -> PermissionFlags;
    fn help(&self, show_emojis: bool, show_key: bool) -> String;
    async fn execute(&self, command: &CommandRequest);
    async fn on_tick(&self);
    async fn on_event(&self, _event: &GameEvent) {}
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
    T: Command<Args> + Send + Sync,
    Args: Parser + CommandFactory + Send + Sync,
{
    fn name(&self) -> String {
        self.command.name()
    }

    fn description(&self) -> String {
        self.command.description()
    }

    fn usage(&self) -> String {
        self.command.usage()
    }

    fn group(&self) -> String {
        self.command.group()
    }

    fn declaration(&self) -> Option<&'static CommandDeclaration> {
        self.declaration
    }

    fn sources(&self) -> CommandSources {
        self.declaration.map_or_else(|| CommandSources::from_required(self.command.required_source()), |d| d.sources)
    }

    fn handler_permissions(&self) -> PermissionFlags {
        self.command.required_permissions()
    }

    fn required_permissions(&self) -> PermissionFlags {
        let mut permissions = self.handler_permissions();
        if let Some(RpcRole::Required(role)) = self.declaration.and_then(|d| d.rpc.as_ref()) {
            match *role {
                "admin" => permissions.insert(PermissionFlags::ADMIN),
                "moderator" => permissions.insert(PermissionFlags::MODERATOR),
                _ => (), // Other named roles are checked by the RPC authorization path.
            }
        }
        permissions
    }

    fn help(&self, show_emojis: bool, show_key: bool) -> String {
        let source_tag = if show_key { self.sources().tag(show_emojis) } else { String::new() };

        let lock = if self.required_permissions().contains(PermissionFlags::ADMIN) { 
            if show_emojis { "🔒" } else { "[Admin]" }
        } else { 
            "" 
        };

        format!("`{}` - {}{} *{}*", self.usage(), source_tag, lock, self.description())
    }

    async fn execute(&self, command: &CommandRequest) {
        let mut args = vec![command.name.clone()];
        args.extend(command.args.clone());

        match Args::try_parse_from(args) {
            Ok(parsed) => {
                self.command.execute(parsed, command).await;
            }
            Err(e) => {
                swarn!("Failed to parse command arguments for {}: {}", command.name, e);
            }
        }
    }

    async fn on_tick(&self) {
        self.command.on_tick().await;
    }

    async fn on_event(&self, event: &GameEvent) {
        self.command.on_event(event).await;
    }
}
