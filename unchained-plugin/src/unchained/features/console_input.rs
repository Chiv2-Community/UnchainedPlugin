//! Route host and client stdin through the command bus or native console.
use crate::unchained::tools::command_parser::parse_command;
#[cfg(all(feature = "cli_commands", feature = "server_registration"))]
use crate::unchained::features::console::try_forward_console;
#[cfg(feature = "cli_commands")]
use crate::unchained::{
    commands::NATIVE_COMMAND_QUEUE,
    events::models::{CommandActor, CommandRequest, GameEvent},
    features::events::EVENT_SYSTEM,
};

/// Where one console (stdin) line goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleRoute {
    /// Nothing to do (empty line, or a server line that cannot be tokenized).
    Ignore,
    /// Forward the line verbatim to the native engine console.
    Native(String),
    /// Publish a plugin command request.
    Command { name: String, args: Vec<String> },
}

/// Clients pass unknown or malformed lines verbatim to the engine. Servers
/// route unknown commands through `cmd` and ignore malformed input.
pub fn route_console_line(line: &str, is_server: bool, is_plugin_command: impl Fn(&str) -> bool) -> ConsoleRoute {
    route_with_raw_args(line, is_server, is_plugin_command).0
}

fn route_with_raw_args(line: &str, is_server: bool, is_plugin_command: impl Fn(&str) -> bool) -> (ConsoleRoute, String) {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return (ConsoleRoute::Ignore, String::new());
    }

    match parse_command(line) {
        Some((name, args, raw_args)) if name.eq_ignore_ascii_case("help") => {
            (ConsoleRoute::Command { name: "help".into(), args }, raw_args)
        }
        Some((name, args, raw_args)) if is_plugin_command(&name.to_lowercase()) => {
            (ConsoleRoute::Command { name, args }, raw_args)
        }
        Some((name, mut args, _)) if is_server => {
            args.insert(0, name);
            (ConsoleRoute::Command { name: "cmd".into(), args }, line.into())
        }
        None if is_server => (ConsoleRoute::Ignore, String::new()),
        _ => (ConsoleRoute::Native(line.into()), String::new()),
    }
}

#[cfg(feature = "cli_commands")]
pub fn spawn_cli_handler() {
    std::thread::spawn(|| {
        let is_server = crate::cli_args().is_server();
        let (source, actor) = CommandActor::console(is_server);
        for buffer in std::io::stdin().lines().map_while(Result::ok) {
            let line = buffer.trim();
            if !is_server && try_forward_console(line) {
                continue;
            }
            let (route, raw_args) = route_with_raw_args(line, is_server, |name| {
                EVENT_SYSTEM.command_subscriber.blocking_lock().accepts(name, &source)
            });
            match route {
                ConsoleRoute::Ignore => {}
                ConsoleRoute::Native(line) => NATIVE_COMMAND_QUEUE.lock().unwrap().push(line),
                ConsoleRoute::Command { name, args } => {
                    EVENT_SYSTEM
                        .game_event_publisher
                        .publish(GameEvent::CommandRequestEvent(CommandRequest {
                            name,
                            args,
                            raw_args,
                            actor: actor.clone(),
                            source: source.clone(),
                        }));
                }
            }
        }
    });
}

#[cfg(all(feature = "cli_commands", not(feature = "server_registration")))]
fn try_forward_console(line: &str) -> bool {
    use crate::unchained::commands::CommandDeclaration;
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
        assert_eq!(route_console_line("# comment", false, known), ConsoleRoute::Ignore);
        assert_eq!(
            route_with_raw_args("say  \"hello world\"\r\n", true, |name| name == "say"),
            (command("say", &["hello world"]), "\"hello world\"".into())
        );
        assert_eq!(
            route_console_line("Mod-List -v\n", false, known),
            command("Mod-List", &["-v"])
        );
        assert_eq!(
            route_console_line("HELP mod-list", true, known),
            command("help", &["mod-list"])
        );
        assert_eq!(
            route_console_line("stat fps\n", false, known),
            ConsoleRoute::Native("stat fps".to_string())
        );
        assert_eq!(
            route_with_raw_args("stat fps", true, known),
            (command("cmd", &["stat", "fps"]), "stat fps".into())
        );
    }
}
