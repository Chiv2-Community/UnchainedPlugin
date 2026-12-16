use crate::unchained::commands::Command;
use crate::unchained::events::models::CommandRequest;
use crate::unchained::tools::hook_globals::globals;
use async_trait::async_trait;
use clap::Parser;
use crate::unchained::runtime_modifications::unchained_integration::game_thread::query_game_thread;

#[unchained_plugin_proc_macros::game_command(input(console), name = "mod-list", about = "Lists all available and active mods")]
#[derive(Parser)]
pub struct ListModsArgs {}

pub struct ListModsCommand;

#[async_trait]
impl Command<ListModsArgs> for ListModsCommand {
    const GROUP: &'static str = "Mod Management";
    async fn execute(&self, _args: ListModsArgs, _command: &CommandRequest) -> Result<(), String> {
        query_game_thread(|| globals().mod_manager.list_mods()).await
    }
}
