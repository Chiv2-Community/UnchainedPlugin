
use crate::unchained::commands::Command;
use crate::unchained::events::models::{CommandRequest, CommandSource, PermissionFlags};
use crate::unchained::tools::hook_globals::globals;
use async_trait::async_trait;
use clap::Parser;

#[derive(Parser, Clone)]
#[command(name = "mod-dump", about = "Dumps mod list. Path is optional")]
pub struct DumpModsArgs {
    pub path: Option<String>,
}

pub struct DumpModsCommand;

#[async_trait]
impl Command<DumpModsArgs> for DumpModsCommand {
    fn group(&self) -> String { "Mod Management".into() }
    fn required_permissions(&self) -> PermissionFlags { PermissionFlags::ADMIN }
    fn required_source(&self) -> Option<CommandSource> { Some(CommandSource::ServerConsole) }
    async fn execute(&self, args: DumpModsArgs, _command: &CommandRequest) {
        let target: &str = args.path.as_deref().unwrap_or("ingame_mod_registry.json");
        let mm_lock = || globals().mod_manager.lock().unwrap();
        if let Some(mm) = mm_lock().as_ref() {
            let _ = mm.serialize_registry(target);
        }
        sinfo!("Registry saved to \'{}\'", target);
    }
}
