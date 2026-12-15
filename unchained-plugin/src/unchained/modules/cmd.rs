use async_trait::async_trait;
use clap::Parser;
use crate::unchained::commands::NATIVE_COMMAND_QUEUE;

use crate::unchained::commands::Command;
use crate::unchained::events::models::CommandRequest;

#[unchained_plugin_proc_macros::game_command(input(server_console, discord), role = "admin", name = "cmd", about = "Execute a console command")]
#[derive(Parser, Clone)]
pub struct CmdArgs {
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub command: Vec<String>,
}

pub struct CmdCommand;

#[async_trait]
impl Command<CmdArgs> for CmdCommand {
    fn group(&self) -> String {
        "Administration".to_string()
    }

    async fn execute(&self, args: CmdArgs, _command: &CommandRequest) {
        let full_command = args.command.join(" ");
        NATIVE_COMMAND_QUEUE.lock().unwrap().push(full_command.clone());
    }
}
