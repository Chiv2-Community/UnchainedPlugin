use clap::{CommandFactory, Parser};
use std::any::TypeId;
use unchained_macros_core_impl::game_command;

mod unchained {
    pub mod commands {
        pub struct CommandDeclaration {
            pub args: fn() -> std::any::TypeId,
            pub console: bool,
            pub chat: bool,
            pub rpc: Option<RpcRole>,
        }
        #[derive(Debug, PartialEq, Eq)]
        pub enum RpcRole {
            Inherit,
            Required(&'static str),
        }
        inventory::collect!(CommandDeclaration);
    }
}

#[game_command(input = [chat, console], role = "moderator", name = "lookup", about = "Look up a player")]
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
    use unchained::commands::RpcRole;
    assert!(lookup.console && lookup.chat);
    assert_eq!(lookup.rpc, Some(RpcRole::Required("moderator")));
    assert_eq!(Lookup::command().get_name(), "lookup");
    assert_eq!(Lookup::parse_from(["lookup", "Ada"]).player, "Ada");
    let local = declaration::<Local>();
    assert!(local.console && !local.chat && local.rpc.is_none());
    let message = declaration::<Message>();
    assert!(!message.console && message.chat);
    assert_eq!(message.rpc, Some(RpcRole::Inherit));
}
