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
use std::sync::Mutex;
use async_trait::async_trait;
use clap::{CommandFactory, Parser};
use crate::unchained::events::models::{ActorIdentity, ActorPermissions, CommandActor, CommandRequest, CommandSource, GameEvent, PermissionFlags};
use crate::unchained::features::events::EVENT_SYSTEM;
use crate::unchained::modules::administration::HostModerationCommand;

pub type CommandResult = anyhow::Result<()>;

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

/// Read-only on the game thread; do not lock the asynchronous command subscriber here.
pub(crate) fn rpc_declaration(name: &str) -> Option<&'static CommandDeclaration> {
    static COMMANDS: std::sync::LazyLock<std::collections::HashMap<String, &'static CommandDeclaration>> =
        std::sync::LazyLock::new(|| inventory::iter::<CommandDeclaration>.into_iter()
            .filter(|d| d.rpc.is_some()).map(|d| ((d.name)().to_ascii_lowercase(), d)).collect());
    COMMANDS.get(&name.to_ascii_lowercase()).copied()
}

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

/// Where one console (stdin) line goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleRoute {
    /// Nothing to do (empty line, or a server line that cannot be tokenized).
    Ignore,
    /// Forward the line verbatim to the native engine console.
    Native(String),
    /// Local server stdin only. RCON also uses CommandSource::ServerConsole.
    HostModeration(Result<HostModerationCommand, String>),
    /// Publish a plugin command request.
    Command { name: String, args: Vec<String> },
}

/// Decides what to do with one console line. Pure logic.
///
/// `is_plugin_command` gets the lowercased first token and tells whether it
/// names a registered, console-eligible plugin command. On a client every line
/// that is not `help` or a plugin command goes to the engine console verbatim,
/// including lines shlex cannot tokenize (`say it's me`).
#[cfg_attr(not(feature = "cli_commands"), allow(dead_code))]
pub fn route_console_line(
    line: &str,
    is_server: bool,
    is_plugin_command: impl Fn(&str) -> bool,
) -> ConsoleRoute {
    let line = line.trim();
    if line.is_empty() {
        return ConsoleRoute::Ignore;
    }
    let Some(parts) = shlex::split(line) else {
        return if is_server { ConsoleRoute::Ignore } else { ConsoleRoute::Native(line.to_string()) };
    };
    let Some(first) = parts.first() else {
        return ConsoleRoute::Ignore;
    };
    let name = first.to_lowercase();
    if is_server {
        if let Some(command) = HostModerationCommand::parse(&name, &parts[1..]) {
            return ConsoleRoute::HostModeration(command);
        }
    }
    if name == "help" {
        ConsoleRoute::Command { name: "help".to_string(), args: parts[1..].to_vec() }
    } else if is_plugin_command(&name) {
        ConsoleRoute::Command { name: first.clone(), args: parts[1..].to_vec() }
    } else if is_server {
        // Server: unrecognized lines go to the engine's `cmd`.
        ConsoleRoute::Command { name: "cmd".to_string(), args: parts }
    } else {
        ConsoleRoute::Native(line.to_string())
    }
}

#[cfg(feature="cli_commands")]
pub fn spawn_cli_handler() {
    std::thread::spawn(move || {
        let input_source = std::io::stdin();
        let mut buffer = String::new();

        let is_server = crate::cli_args().is_server();
        let source = if is_server { CommandSource::ServerConsole } else { CommandSource::ClientConsole };
        while input_source.read_line(&mut buffer).is_ok_and(|count| count != 0) {
            #[cfg(feature = "server_registration")]
            if crate::cli_args().is_server()
                && crate::unchained::modules::administration_roles::handle_server_console(&buffer)
            {
                buffer.clear();
                continue;
            }
            let line = buffer.trim();
            if !is_server {
                #[cfg(feature = "server_registration")]
                let handled = crate::unchained::runtime_modifications::commands::rpc::try_forward_console(line);
                #[cfg(not(feature = "server_registration"))]
                let handled = line.split_whitespace().next().and_then(rpc_declaration).is_some();
                if handled {
                    #[cfg(not(feature = "server_registration"))]
                    swarn!("Admin RPC support is disabled");
                    buffer.clear();
                    continue;
                }
            }
            // A line names a plugin command when it matches a registered
            // command that is console-eligible (ServerConsole or
            // source-agnostic). This check runs on every instance so the
            // console works for both dedicated servers and clients.
            let is_plugin_command = |name: &str| {
                EVENT_SYSTEM.command_subscriber.blocking_lock()
                    .get_registered_commands()
                    .iter()
                    .any(|registered_command|
                        registered_command.name().to_lowercase() == name
                            && registered_command.sources().accepts(&source)
                    )
            };

            match route_console_line(&buffer, is_server, is_plugin_command) {
                ConsoleRoute::Ignore => {}
                ConsoleRoute::HostModeration(command) => {
                    match command.and_then(HostModerationCommand::run) {
                        Ok(message) => sinfo!("{message}"),
                        Err(error) => swarn!("{error}"),
                    }
                }
                ConsoleRoute::Native(line) => NATIVE_COMMAND_QUEUE.lock().unwrap().push(line),
                ConsoleRoute::Command { name, args } => {
                    EVENT_SYSTEM.game_event_publisher.publish(GameEvent::CommandRequestEvent(CommandRequest {
                        name,
                        args,
                        raw_args: buffer.clone(),
                        actor: CommandActor {
                            identity: if is_server { ActorIdentity::ServerConsole } else { ActorIdentity::ClientConsole },
                            permissions: ActorPermissions {
                                flags: PermissionFlags::all(),
                            },
                            display_name: if is_server { "Server Console" } else { "Client Console" }.to_string(),
                        },
                        source: source.clone(),
                    }));
                }
            }
            buffer.clear();
        }
    });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn command(name: &str, args: &[&str]) -> ConsoleRoute {
        ConsoleRoute::Command {
            name: name.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
        }
    }

    #[test]
    fn client_lines_shlex_cannot_parse_go_to_the_native_console() {
        let known = |name: &str| name == "mod-list";
        for line in ["say it's me\n", "open \"Some Map", "exec foo\\"] {
            assert_eq!(
                route_console_line(line, false, known),
                ConsoleRoute::Native(line.trim().to_string())
            );
        }
        // Servers never forwarded these lines; that is unchanged.
        assert_eq!(route_console_line("say it's me", true, known), ConsoleRoute::Ignore);
    }

    #[test]
    fn console_lines_are_routed_by_instance_and_command() {
        let known = |name: &str| name == "mod-list";
        assert_eq!(route_console_line("  \r\n", false, known), ConsoleRoute::Ignore);
        assert_eq!(route_console_line("", true, known), ConsoleRoute::Ignore);
        assert_eq!(route_console_line("Mod-List -v\n", false, known), command("Mod-List", &["-v"]));
        assert_eq!(route_console_line("HELP mod-list", true, known), command("help", &["mod-list"]));
        assert_eq!(
            route_console_line("stat fps\n", false, known),
            ConsoleRoute::Native("stat fps".to_string())
        );
        assert_eq!(route_console_line("stat fps", true, known), command("cmd", &["stat", "fps"]));
    }

    #[test_case::test_case("BanById abc permanent", &["BanById", "abc", "permanent"]; "ban id")]
    #[test_case::test_case("BanByName abc permanent", &["BanByName", "abc", "permanent"]; "ban name")]
    #[test_case::test_case("UnbanById abc", &["UnbanById", "abc"]; "unban id")]
    fn account_moderation_routes_to_native_cmd(line: &str, tokens: &[&str]) {
        assert_eq!(route_console_line(line, true, |_| false), command("cmd", tokens));
    }

    #[test_case::test_case("192.0.2.1"; "IPv4")]
    #[test_case::test_case("2001:db8::1"; "IPv6")]
    #[test_case::test_case("::ffff:192.0.2.1"; "mapped IPv4")]
    fn host_ip_moderation_preserves_literal_reasons(ip: &str) {
        use crate::unchained::modules::administration::{BanDuration, IpBanCommand};
        for (line, expected) in [
            (
                format!(r#"BaNByIP {ip} PERMANENT "--" "Rule  #3" --help"#),
                HostModerationCommand::Change(IpBanCommand::Ban {
                    ip: ip.parse().unwrap(),
                    duration: BanDuration::Permanent,
                    reason: Some("-- Rule  #3 --help".into()),
                }),
            ),
            (
                format!(r#"UnbanByIP {ip} -- "Rule  #3""#),
                HostModerationCommand::Change(IpBanCommand::Unban {
                    ip: ip.parse().unwrap(),
                    reason: Some("-- Rule  #3".into()),
                }),
            ),
        ] {
            assert_eq!(
                route_console_line(&line, true, |_| false),
                ConsoleRoute::HostModeration(Ok(expected))
            );
            assert_eq!(route_console_line(&line, false, |_| false), ConsoleRoute::Native(line));
        }
    }

    #[test_case::test_case(r#""--" 192.0.2.1"#; "quoted terminator")]
    #[test_case::test_case("--help"; "flag")]
    #[test_case::test_case("example.test"; "hostname")]
    #[test_case::test_case("192.0.2.0/24"; "subnet")]
    #[test_case::test_case("192.0.2.1:7777"; "IPv4 with port")]
    #[test_case::test_case("[2001:db8::1]:7777"; "IPv6 with port")]
    fn host_ip_moderation_rejects_invalid_target(target: &str) {
        for line in [format!("BanByIp {target} permanent"), format!("UnbanByIp {target}")] {
            assert!(matches!(route_console_line(&line, true, |_| false), ConsoleRoute::HostModeration(Err(_))));
        }
    }

    #[test_case::test_case("BanByIp 192.0.2.1 -- permanent"; "duration must not shift")]
    #[test_case::test_case("BanByIp 192.0.2.1"; "missing duration")]
    #[test_case::test_case("UnbanByIp"; "missing unban target")]
    #[test_case::test_case(&format!("BanByIp 192.0.2.1 12 {}", "é".repeat(2049)); "overlong ban reason")]
    #[test_case::test_case(&format!("UnbanByIp 192.0.2.1 {}", "é".repeat(2049)); "overlong unban reason")]
    #[test_case::test_case("BanHistory"; "missing history query")]
    #[test_case::test_case(r#"BanHistory "  ""#; "blank history query")]
    #[test_case::test_case(&format!("BanDetails {}", "é".repeat(257)); "overlong details query")]
    #[test_case::test_case("BanList --"; "list takes no arguments")]
    fn invalid_host_moderation_does_not_fall_through(line: &str) {
        assert!(matches!(route_console_line(line, true, |_| false), ConsoleRoute::HostModeration(Err(_))));
    }

    #[test_case::test_case(r#"BaNHiStOrY "--" "Player  One""#, HostModerationCommand::History("-- Player  One".into()); "literal history query")]
    #[test_case::test_case("banhistory --", HostModerationCommand::History("--".into()); "literal standalone terminator")]
    #[test_case::test_case("BanDetails --help", HostModerationCommand::Details("--help".into()); "literal details query")]
    #[test_case::test_case("BanList", HostModerationCommand::List; "list")]
    fn host_reports_use_literal_queries(line: &str, expected: HostModerationCommand) {
        assert_eq!(route_console_line(line, true, |_| false), ConsoleRoute::HostModeration(Ok(expected)));
        assert_eq!(route_console_line(line, false, |_| false), ConsoleRoute::Native(line.into()));
    }
}
