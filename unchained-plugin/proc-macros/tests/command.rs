use clap::{CommandFactory, Parser};
use std::any::TypeId;
use unchained::commands::{CommandDeclaration, RpcRole};
use unchained_plugin_proc_macros::game_command;

mod unchained {
    pub mod commands {
        pub trait CommandArgs {
            const DECLARATION: CommandDeclaration;
        }
        pub struct CommandDeclaration {
            pub name: fn() -> String,
            pub args: fn() -> std::any::TypeId,
            pub sources: CommandSources,
            pub rpc: Option<RpcRole>,
        }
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

#[game_command(
    input(chat, console),
    role = "moderator",
    name = "lookup",
    alias = "find",
    alias = "search"
)]
#[derive(Parser)]
struct Lookup {
    player: String,
}

#[game_command(input(discord, chat), rpc = true)]
#[derive(Parser)]
struct ChatAndDiscord {}

#[game_command(input(server_console), rpc = false)]
#[derive(Parser)]
struct HostOnly {}

#[game_command(input(any))]
#[derive(Parser)]
struct Anywhere {}

fn declaration<T: unchained::commands::CommandArgs + 'static>(rpc: Option<RpcRole>) -> &'static CommandDeclaration {
    let mut matches = inventory::iter::<CommandDeclaration>
        .into_iter()
        .filter(|d| (d.args)() == TypeId::of::<T>());
    let declaration = matches.next().unwrap();
    assert!(matches.next().is_none());
    assert_eq!(declaration.rpc, rpc);
    assert_eq!(T::DECLARATION.rpc, rpc);
    assert_eq!((T::DECLARATION.name)(), (declaration.name)());
    declaration
}

#[test]
fn preserves_clap_options_and_arguments() {
    let lookup = declaration::<Lookup>(Some(RpcRole::Required("moderator")));
    let s = &lookup.sources;
    assert!(s.console && s.server_console && s.chat && !s.discord);
    assert_eq!((lookup.name)(), "lookup");
    assert_eq!(
        Lookup::command().get_all_aliases().collect::<Vec<_>>(),
        ["find", "search"]
    );
    assert_eq!(Lookup::parse_from(["lookup", "Ada"]).player, "Ada");
}

#[test]
fn registers_sources_and_rpc_policy() {
    let mixed = &declaration::<ChatAndDiscord>(Some(RpcRole::Inherit)).sources;
    assert!(mixed.chat && mixed.discord && !mixed.console && !mixed.server_console);
    let host = &declaration::<HostOnly>(None).sources;
    assert!(host.server_console && !host.console && !host.discord && !host.chat);
    let all = &declaration::<Anywhere>(None).sources;
    assert!(all.discord && all.chat && all.console && all.server_console);
}
