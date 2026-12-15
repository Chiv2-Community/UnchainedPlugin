
use crate::unchained::commands::Command;
use crate::unchained::events::models::CommandRequest;
use crate::unchained::tools::hook_globals::globals;
use async_trait::async_trait;
use clap::Parser;

#[unchained_plugin_proc_macros::game_command(
    input(server_console), role = "admin", name = "mod-dump", about = "Dumps mod list. Path is optional"
)]
#[derive(Parser, Clone)]
pub struct DumpModsArgs {
    pub path: Option<String>,
}

pub struct DumpModsCommand;

#[async_trait]
impl Command<DumpModsArgs> for DumpModsCommand {
    const GROUP: &'static str = "Mod Management";
    async fn execute(&self, args: DumpModsArgs, _command: &CommandRequest) -> Result<(), String> {
        let target: &str = args.path.as_deref().unwrap_or("ingame_mod_registry.json");
        let manager = globals().mod_manager.lock().unwrap().clone().ok_or("Mod manager unavailable")?;
        manager.serialize_registry(target).map_err(|error| error.to_string())?;
        sinfo!("Registry saved to \'{}\'", target);
        Ok(())
    }
}
