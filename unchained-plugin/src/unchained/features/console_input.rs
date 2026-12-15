//! Route console input through the command bus or the native engine.
#[cfg(feature = "server_registration")]
use crate::unchained::features::console::try_forward_console;
use crate::unchained::tools::command_parser::{parse_command, Command};
use crate::unchained::{
    commands::{CommandDeclaration, NATIVE_COMMAND_QUEUE},
    events::models::{CommandActor, GameEvent},
    features::events::EVENT_SYSTEM,
};

#[derive(Clone, Copy)]
pub(crate) enum ConsoleInput {
    Stdin,
    Engine,
    Rcon,
}

impl ConsoleInput {
    fn allows(self, name: &str, declaration: &CommandDeclaration) -> bool {
        // Engine calls lack a player identity. Loopback RCON historically grants only `say`.
        declaration.rpc.is_none() || matches!(self, Self::Stdin) || (matches!(self, Self::Rcon) && name == "say")
    }
}

/// Where one console line goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleRoute {
    /// Nothing to do (empty line, or a server line that cannot be tokenized).
    Ignore,
    /// Forward the line verbatim to the native engine console.
    Native(String),
    /// Publish a plugin command request.
    Command(Command),
}

/// Both consoles forward unknown commands to the engine. Only clients forward malformed input.
pub fn route_console_line(line: &str, is_server: bool, is_plugin_command: impl Fn(&str) -> bool) -> ConsoleRoute {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return ConsoleRoute::Ignore;
    }

    match parse_command(line) {
        Some(command) if command.name == "help" || is_plugin_command(&command.name) => {
            ConsoleRoute::Command(command)
        }
        None if is_server => ConsoleRoute::Ignore,
        _ => ConsoleRoute::Native(line.into()),
    }
}

#[cfg(feature = "cli_commands")]
pub fn spawn_cli_handler() {
    std::thread::spawn(|| {
        for buffer in std::io::stdin().lines().map_while(Result::ok) {
            submit_console_line(&buffer, ConsoleInput::Stdin);
        }
    });
}

pub(crate) fn submit_console_line(line: &str, input: ConsoleInput) {
    if let Some(native) = dispatch_console_line(line, input) {
        NATIVE_COMMAND_QUEUE.lock().unwrap().push(native);
    }
}

/// Return the native fallback to the caller: stdin queues it, the engine runs it directly.
pub(crate) fn dispatch_console_line(line: &str, input: ConsoleInput) -> Option<String> {
    let is_server = crate::cli_args().is_server();
    let line = line.trim();
    if !is_server && try_forward_console(line) {
        return None;
    }
    let (source, actor) = CommandActor::console(is_server);
    let registered = |name: &str| EVENT_SYSTEM.command_subscriber.declaration(name)
        .is_some_and(|d| d.sources.accepts(&source) && input.allows(name, d));
    match route_console_line(line, is_server, registered) {
        ConsoleRoute::Ignore => None,
        ConsoleRoute::Native(line) => Some(line),
        ConsoleRoute::Command(command) => {
            EVENT_SYSTEM.game_event_publisher.publish(GameEvent::CommandRequestEvent(command.into_request(actor, source)));
            None
        }
    }
}

#[cfg(not(feature = "server_registration"))]
fn try_forward_console(line: &str) -> bool {
    use std::sync::LazyLock;

    // Remote handlers are declared in inventory but aren't registered on clients.
    static RPC_NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
        inventory::iter::<CommandDeclaration>
            .into_iter()
            .filter(|d| d.rpc.is_some())
            .map(|d| (d.name)())
            .collect()
    });
    let Some(name) = line.split_whitespace().next() else { return false };
    if !RPC_NAMES.iter().any(|rpc| rpc.eq_ignore_ascii_case(name)) {
        return false;
    }
    swarn!("Admin RPC support is disabled");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rcon_only_grants_say_among_privileged_commands() {
        use crate::unchained::commands::CommandArgs;
        use crate::unchained::modules::{cmd::CmdArgs, say::SayArgs};
        assert!(ConsoleInput::Rcon.allows("say", &SayArgs::DECLARATION));
        assert!(!ConsoleInput::Rcon.allows("cmd", &CmdArgs::DECLARATION));
        assert!(!ConsoleInput::Engine.allows("cmd", &CmdArgs::DECLARATION));
        assert!(ConsoleInput::Stdin.allows("cmd", &CmdArgs::DECLARATION));
        assert_eq!(
            route_console_line("SaY \"!cmd quit\"", true, |name| name == "say"),
            command("say", &["!cmd quit"], "\"!cmd quit\"")
        );
    }

    fn command(name: &str, args: &[&str], raw_args: &str) -> ConsoleRoute {
        ConsoleRoute::Command(Command {
            name: name.to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
            raw_args: raw_args.into(),
        })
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
        assert_eq!(route_console_line("say it's me", true, known), ConsoleRoute::Ignore);
    }

    #[test]
    fn console_lines_are_routed_by_instance_and_command() {
        let known = |name: &str| name == "mod-list";
        assert_eq!(route_console_line("  \r\n", false, known), ConsoleRoute::Ignore);
        assert_eq!(route_console_line("", true, known), ConsoleRoute::Ignore);
        assert_eq!(route_console_line("# comment", false, known), ConsoleRoute::Ignore);
        assert_eq!(
            route_console_line("say  \"hello world\"\r\n", true, |name| name == "say"),
            command("say", &["hello world"], "\"hello world\"")
        );
        assert_eq!(
            route_console_line("Mod-List -v\n", false, known),
            command("mod-list", &["-v"], "-v")
        );
        assert_eq!(
            route_console_line("HELP mod-list", true, known),
            command("help", &["mod-list"], "mod-list")
        );
        let native = r#"Open  "Some Map" -Flag"#;
        for is_server in [false, true] {
            assert_eq!(route_console_line(native, is_server, known), ConsoleRoute::Native(native.into()));
        }
    }
}
