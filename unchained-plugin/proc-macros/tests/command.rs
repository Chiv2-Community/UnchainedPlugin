use clap::{CommandFactory, Parser};
use std::any::TypeId;
use unchained_plugin_proc_macros::game_command;

mod unchained {
    pub mod commands {
        pub struct CommandDeclaration {
            pub name: fn() -> String,
            pub args: fn() -> std::any::TypeId,
            pub sources: CommandSources,
            pub rpc: Option<RpcRole>,
        }
        #[derive(Debug, PartialEq, Eq)]
        pub struct CommandSources {
            pub console: bool,
            pub server_console: bool,
            pub chat: bool,
            pub discord: bool,
        }
        #[derive(Debug, PartialEq, Eq)]
        pub enum RpcRole {
            Inherit,
            Required(&'static str),
        }
        inventory::collect!(CommandDeclaration);
    }
}

#[game_command(input = [chat, console], role = "moderator", name = "lookup", alias = "find", alias = "search")]
#[derive(Parser)]
struct Lookup {
    player: String,
}

#[game_command(input = [console], name = "local", rpc = false)]
#[derive(Parser)]
struct Local {}

#[game_command(input = [chat], name = "message", rpc = true)]
#[derive(Parser)]
struct Message {}

#[game_command(input = [discord, chat])]
#[derive(Parser)]
struct ChatAndDiscord {}

#[game_command(input = [server_console])]
#[derive(Parser)]
struct HostOnly {}

#[game_command(input = any)]
#[derive(Parser)]
struct Anywhere {}

#[test]
fn declarations_preserve_clap_and_register_each_args_type_once() {
    fn declaration<T: 'static>() -> &'static unchained::commands::CommandDeclaration {
        let mut matches = inventory::iter::<unchained::commands::CommandDeclaration>
            .into_iter()
            .filter(|d| (d.args)() == TypeId::of::<T>());
        let declaration = matches.next().unwrap();
        assert!(matches.next().is_none());
        declaration
    }
    let lookup = declaration::<Lookup>();
    assert_eq!((lookup.name)(), "lookup");
    use unchained::commands::RpcRole;
    assert!(lookup.sources.console && lookup.sources.chat && !lookup.sources.discord);
    assert_eq!(lookup.rpc, Some(RpcRole::Required("moderator")));
    assert_eq!(Lookup::command().get_name(), "lookup");
    assert_eq!(
        Lookup::command().get_all_aliases().collect::<Vec<_>>(),
        ["find", "search"]
    );
    assert_eq!(Lookup::parse_from(["lookup", "Ada"]).player, "Ada");
    let local = declaration::<Local>();
    assert!(local.sources.console && local.sources.server_console && !local.sources.chat && local.rpc.is_none());
    let message = declaration::<Message>();
    assert!(!message.sources.console && message.sources.chat);
    assert_eq!(message.rpc, Some(RpcRole::Inherit));
    let mixed = &declaration::<ChatAndDiscord>().sources;
    assert!(mixed.discord && mixed.chat && !mixed.console);
    let all = &declaration::<Anywhere>().sources;
    assert!(all.discord && all.chat && all.console && all.server_console);
    let host = &declaration::<HostOnly>().sources;
    assert!(host.server_console && !host.console && !host.discord && !host.chat);
}
