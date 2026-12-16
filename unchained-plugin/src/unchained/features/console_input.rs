//! Route console input through the command bus or the native engine.
#[cfg(feature = "server_registration")]
use crate::unchained::features::console::try_forward_console;
use crate::unchained::{
    commands::{queue_native_command, CommandDeclaration},
    events::models::{CommandActor, CommandSource, GameEvent},
    features::events::EVENT_SYSTEM,
    modules::administration::HostModerationCommand,
    tools::command_parser::{command_words, Command},
};

#[derive(Clone, Copy)]
pub(crate) enum ConsoleInput {
    Stdin,
    Engine,
    Rcon,
}

impl ConsoleInput {
    pub(super) fn read_lines(self, reader: impl std::io::BufRead) {
        for line in reader.lines().map_while(Result::ok) {
            if let Some(native) = dispatch_console_line(&line, self) {
                queue_native_command(native);
            }
        }
    }

    fn allows(self, name: &str, declaration: &CommandDeclaration) -> bool {
        declaration.rpc.is_none() || match self {
            Self::Stdin => true,
            Self::Engine => false,
            Self::Rcon => name == "say" || (cfg!(feature = "server_registration") && matches!(name, "add-role" | "remove-role")),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ConsoleRoute {
    Ignore,
    Native,
    HostModeration(Result<HostModerationCommand, String>),
    Command(Command),
}

/// Both consoles forward unknown commands to the engine. Only clients forward malformed input.
fn route_console_line(line: &str, is_server: bool, is_plugin_command: impl Fn(&str) -> bool) -> ConsoleRoute {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return ConsoleRoute::Ignore;
    }

    let Some((name, args)) = command_words(line) else {
        return if is_server { ConsoleRoute::Ignore } else { ConsoleRoute::Native };
    };
    if is_server {
        if let Some(command) = HostModerationCommand::parse(&name, &args) {
            return ConsoleRoute::HostModeration(command);
        }
    }
    if name == "help" || is_plugin_command(&name) {
        ConsoleRoute::Command(Command::from_words(line, name, args))
    } else {
        ConsoleRoute::Native
    }
}

/// Return the native fallback to the caller: stdin queues it, the engine runs it directly.
pub(crate) fn dispatch_console_line(line: &str, input: ConsoleInput) -> Option<&str> {
    let is_server = crate::cli_args().is_server();
    let line = line.trim();
    if matches!(input, ConsoleInput::Rcon) && !line.is_empty() {
        swarn!("RCON Received: {line}");
    }
    if !is_server && try_forward_console(line) {
        return None;
    }
    let source = CommandSource::console(is_server);
    let registered = |name: &str| EVENT_SYSTEM.command_subscriber.declaration(name)
        .is_some_and(|d| input.allows(name, d) && d.sources.contains(&source));
    match route_console_line(line, is_server, registered) {
        ConsoleRoute::Ignore => None,
        ConsoleRoute::Native => Some(line),
        ConsoleRoute::HostModeration(command) => {
            if matches!(input, ConsoleInput::Stdin) {
                match command.and_then(HostModerationCommand::run) {
                    Ok(message) => sinfo!("{message}"),
                    Err(error) => swarn!("{error}"),
                }
            }
            None
        }
        ConsoleRoute::Command(command) => {
            let actor = CommandActor::console(is_server);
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
    fn rcon_grants_say_and_role_edits_but_not_cmd() {
        use crate::unchained::commands::CommandArgs;
        use crate::unchained::modules::{cmd::CmdArgs, say::SayArgs};
        assert!(ConsoleInput::Rcon.allows("say", &SayArgs::DECLARATION));
        assert!(!ConsoleInput::Rcon.allows("cmd", &CmdArgs::DECLARATION));
        #[cfg(feature = "server_registration")]
        {
            use crate::unchained::modules::administration_roles::{AddRoleArgs, RemoveRoleArgs};
            assert!(ConsoleInput::Rcon.allows("add-role", &AddRoleArgs::DECLARATION));
            assert!(ConsoleInput::Rcon.allows("remove-role", &RemoveRoleArgs::DECLARATION));
        }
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
                ConsoleRoute::Native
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
            assert_eq!(route_console_line(native, is_server, known), ConsoleRoute::Native);
        }
    }

    #[test_case::test_case("BanById abc permanent"; "ban id")]
    #[test_case::test_case("BanByName abc permanent"; "ban name")]
    #[test_case::test_case("UnbanById abc"; "unban id")]
    fn account_moderation_routes_to_native_cmd(line: &str) {
        assert_eq!(route_console_line(line, true, |_| false), ConsoleRoute::Native);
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
            assert_eq!(route_console_line(&line, false, |_| false), ConsoleRoute::Native);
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
            ConsoleRoute::Native
        );
    }
}
