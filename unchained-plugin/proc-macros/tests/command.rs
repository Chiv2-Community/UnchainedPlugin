use clap::{CommandFactory, Parser};
use std::any::TypeId;
use unchained::commands::{CommandDeclaration, RpcRole};
use unchained_plugin_proc_macros::game_command;

#[path = "../../src/unchained/commands/declaration.rs"]
pub mod declaration;
mod unchained {
    pub use crate::declaration as commands;
}
use declaration::CommandSource::*;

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

fn declaration<T: unchained::commands::CommandArgs>(rpc: Option<RpcRole>) -> &'static CommandDeclaration {
    let mut matches = inventory::iter::<CommandDeclaration>
        .into_iter()
        .filter(|d| d.command_type == TypeId::of::<T>());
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
    assert_eq!(lookup.sources, [ServerConsole, ClientConsole, GameChat]);
    assert_eq!((lookup.name)(), "lookup");
    assert_eq!(
        Lookup::command().get_all_aliases().collect::<Vec<_>>(),
        ["find", "search"]
    );
    assert_eq!(Lookup::parse_from(["lookup", "Ada"]).player, "Ada");
}

#[test]
fn registers_sources_and_rpc_policy() {
    assert_eq!(
        declaration::<ChatAndDiscord>(Some(RpcRole::Inherit)).sources,
        [GameChat, Discord]
    );
    assert_eq!(declaration::<HostOnly>(None).sources, [ServerConsole]);
    assert_eq!(
        declaration::<Anywhere>(None).sources,
        [ServerConsole, ClientConsole, GameChat, Discord]
    );
}
