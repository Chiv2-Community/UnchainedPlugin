use async_trait::async_trait;
use clap::Parser;
use crate::unchained::commands::Command;
use crate::unchained::events::models::{CommandActor, CommandRequest, CommandSource};

#[unchained_plugin_proc_macros::game_command(input(any), name = "test", about = "A test command using clap")]
#[derive(Parser, Debug, Clone)]
pub struct TestArgs {
    /// A test argument (positional)
    pub message: String,
    /// A flag (positional)
    pub flag: String,
}

pub struct TestCommand;

#[async_trait]
impl Command<TestArgs> for TestCommand {
    async fn execute(&self, _args: TestArgs, _command: &CommandRequest) -> Result<(), String> { Ok(()) }
}

pub fn mock_actor(name: &str) -> CommandActor {
    CommandActor::player(123, name.into())
}

pub fn mock_command_request(actor: CommandActor, name: &str, args: Vec<String>) -> CommandRequest {
    CommandRequest {
        name: name.to_string(),
        raw_args: args.join(" "),
        args,
        actor,
        source: CommandSource::GameChat,
    }
}
