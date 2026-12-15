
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
    fn group(&self) -> String { "Mod Management".into() }
    async fn execute(&self, args: DumpModsArgs, _command: &CommandRequest) {
        let target: &str = args.path.as_deref().unwrap_or("ingame_mod_registry.json");
        let mm_lock = || globals().mod_manager.lock().unwrap();
        if let Some(mm) = mm_lock().as_ref() {
            let _ = mm.serialize_registry(target);
        }
        sinfo!("Registry saved to \'{}\'", target);
    }
}
