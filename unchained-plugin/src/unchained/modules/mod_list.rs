
use crate::unchained::commands::Command;
use crate::unchained::events::models::CommandRequest;
use crate::unchained::tools::hook_globals::globals;
use async_trait::async_trait;
use clap::Parser;
use crate::unchained::runtime_modifications::unchained_integration::game_thread::query_game_thread;

#[unchained_plugin_proc_macros::game_command(input(console), name = "mod-list", about = "Lists all available and active mods")]
#[derive(Parser, Clone)]
pub struct ListModsArgs {}

pub struct ListModsCommand;

#[async_trait]
impl Command<ListModsArgs> for ListModsCommand {
    const GROUP: &'static str = "Mod Management";
    async fn execute(&self, _args: ListModsArgs, _command: &CommandRequest) -> Result<(), String> {
        query_game_thread(|| {
            let mm = globals().mod_manager.lock().unwrap().clone().ok_or("Mod manager unavailable")?;
            if mm.get_available().is_empty() {
                mm.scan_asset_registry();
            } else {
                mm.scan_active_mod_actors()?;
            }
            mm.dump_to_console();
            Ok(())
        }).await
    }
}
