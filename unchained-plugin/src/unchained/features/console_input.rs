//! Route host and client stdin and queue commands for the native console.
#[cfg(all(feature = "cli_commands", not(feature = "server_registration")))]
use crate::unchained::commands::CommandDeclaration;
use crate::unchained::modules::administration::HostModerationCommand;
#[cfg(feature = "cli_commands")]
use crate::unchained::{
    events::models::{
        ActorIdentity, ActorPermissions, CommandActor, CommandRequest, CommandSource, GameEvent, PermissionFlags,
    },
    features::events::EVENT_SYSTEM,
};
use std::sync::Mutex;

pub static NATIVE_COMMAND_QUEUE: Mutex<Vec<String>> = Mutex::new(Vec::new());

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
pub fn route_console_line(line: &str, is_server: bool, is_plugin_command: impl Fn(&str) -> bool) -> ConsoleRoute {
    let line = line.trim();
    if line.is_empty() {
        return ConsoleRoute::Ignore;
    }
    let Some(parts) = shlex::split(line) else {
        return if is_server {
            ConsoleRoute::Ignore
        } else {
            ConsoleRoute::Native(line.to_string())
        };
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
        ConsoleRoute::Command {
            name: "help".to_string(),
            args: parts[1..].to_vec(),
        }
    } else if is_plugin_command(&name) {
        ConsoleRoute::Command {
            name: first.clone(),
            args: parts[1..].to_vec(),
        }
    } else if is_server {
        // Server: unrecognized lines go to the engine's `cmd`.
        ConsoleRoute::Command {
            name: "cmd".to_string(),
            args: parts,
        }
    } else {
        ConsoleRoute::Native(line.to_string())
    }
}

#[cfg(feature = "cli_commands")]
pub fn spawn_cli_handler() {
    std::thread::spawn(move || {
        let input_source = std::io::stdin();
        let mut buffer = String::new();

        let is_server = crate::cli_args().is_server();
        let source = if is_server {
            CommandSource::ServerConsole
        } else {
            CommandSource::ClientConsole
        };
        while input_source.read_line(&mut buffer).is_ok_and(|count| count != 0) {
            let line = buffer.trim();
            if !is_server {
                #[cfg(feature = "server_registration")]
                let handled = crate::unchained::features::console::try_forward_console(line);
                #[cfg(not(feature = "server_registration"))]
                let handled = line.split_whitespace().next().is_some_and(|name| {
                    inventory::iter::<CommandDeclaration>
                        .into_iter()
                        .any(|d| d.rpc.is_some() && (d.name)().eq_ignore_ascii_case(name))
                });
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
                EVENT_SYSTEM
                    .command_subscriber
                    .blocking_lock()
                    .get_registered_commands()
                    .iter()
                    .any(|registered_command| {
                        registered_command.name().to_lowercase() == name
                            && registered_command.sources().accepts(&source)
                    })
            };

            match route_console_line(&buffer, is_server, is_plugin_command) {
                ConsoleRoute::Ignore => {}
                ConsoleRoute::HostModeration(command) => match command.and_then(HostModerationCommand::run) {
                    Ok(message) => sinfo!("{message}"),
                    Err(error) => swarn!("{error}"),
                },
                ConsoleRoute::Native(line) => NATIVE_COMMAND_QUEUE.lock().unwrap().push(line),
                ConsoleRoute::Command { name, args } => {
                    EVENT_SYSTEM
                        .game_event_publisher
                        .publish(GameEvent::CommandRequestEvent(CommandRequest {
                            name,
                            args,
                            raw_args: buffer.clone(),
                            actor: CommandActor {
                                identity: if is_server {
                                    ActorIdentity::ServerConsole
                                } else {
                                    ActorIdentity::ClientConsole
                                },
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
            route_console_line("stat fps", true, known),
            command("cmd", &["stat", "fps"])
        );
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
            assert!(matches!(
                route_console_line(&line, true, |_| false),
                ConsoleRoute::HostModeration(Err(_))
            ));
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
        assert!(matches!(
            route_console_line(line, true, |_| false),
            ConsoleRoute::HostModeration(Err(_))
        ));
    }

    #[test_case::test_case(r#"BaNHiStOrY "--" "Player  One""#, HostModerationCommand::History("-- Player  One".into()); "literal history query")]
    #[test_case::test_case("banhistory --", HostModerationCommand::History("--".into()); "literal standalone terminator")]
    #[test_case::test_case("BanDetails --help", HostModerationCommand::Details("--help".into()); "literal details query")]
    #[test_case::test_case("BanList", HostModerationCommand::List; "list")]
    fn host_reports_use_literal_queries(line: &str, expected: HostModerationCommand) {
        assert_eq!(
            route_console_line(line, true, |_| false),
            ConsoleRoute::HostModeration(Ok(expected))
        );
        assert_eq!(
            route_console_line(line, false, |_| false),
            ConsoleRoute::Native(line.into())
        );
    }
}
