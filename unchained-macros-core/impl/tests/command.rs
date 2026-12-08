use clap::{CommandFactory, Parser};
use std::any::TypeId;
use unchained_macros_core_impl::{chat_command, console_command};

mod unchained {
    pub mod commands {
        pub struct CommandDeclaration {
            pub args: fn() -> std::any::TypeId,
            pub console: bool,
            pub chat: bool,
            pub rpc: bool,
            pub role: Option<&'static str>,
        }
        inventory::collect!(CommandDeclaration);
    }
}

#[chat_command(role = "moderator")]
#[console_command(name = "lookup", about = "Look up a player")]
#[derive(Parser)]
struct Lookup {
    player: String,
}

#[console_command(name = "local", rpc = false)]
#[derive(Parser)]
struct Local {}

#[chat_command(name = "message", rpc = true)]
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
    assert!(lookup.console && lookup.chat && lookup.rpc);
    assert_eq!(lookup.role, Some("moderator"));
    assert_eq!(Lookup::command().get_name(), "lookup");
    assert_eq!(Lookup::parse_from(["lookup", "Ada"]).player, "Ada");
    let local = declaration::<Local>();
    assert!(local.console && !local.chat && !local.rpc);
    let message = declaration::<Message>();
    assert!(!message.console && message.chat && message.rpc);
}
