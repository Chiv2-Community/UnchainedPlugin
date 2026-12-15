
use crate::unchained::commands::Command;
use crate::unchained::events::models::CommandRequest;
use async_trait::async_trait;
use clap::Parser;

#[unchained_plugin_proc_macros::game_command(
    input(console), name = "listmodmaps", about = "Lists mod assets currently known to the Asset Registry under /Game/Mods"
)]
#[derive(Parser, Clone)]
pub struct ListModMapsArgs {}

pub struct ListModMapsCommand;

#[async_trait]
impl Command<ListModMapsArgs> for ListModMapsCommand {
    const GROUP: &'static str = "Mod Management";
    async fn execute(&self, _args: ListModMapsArgs, _command: &CommandRequest) -> Result<(), String> {
        use crate::unchained::runtime_modifications::unchained_integration::game_thread::query_game_thread;
        sinfo!("Querying the Asset Registry for /Game/Mods on the game thread");
        let (maps, others) = query_game_thread(|| {
            let assets = unsafe {
                use unchained_sdk::Chivalry2::Engine::{EFindName, FAssetData, FName, IAssetRegistry, TArray};
                IAssetRegistry::asset_registry_interface().and_then(|registry| {
                    let mut assets = TArray::<FAssetData>::default();
                    if registry.GetAssetsByPath(
                        FName::with_type("/Game/Mods", EFindName::Find),
                        &mut assets,
                        true,
                        false,
                    ) {
                        Ok(assets)
                    } else {
                        Err("GetAssetsByPath returned false for /Game/Mods".to_string())
                    }
                })
            }?;
            let mut maps = Vec::new();
            let mut others = Vec::new();
            for asset in assets.as_slice() {
                if asset.ObjectPath.comparison_index.value == 0 { continue; }
                let list = if asset.AssetClass.to_string() == "World" { &mut maps } else { &mut others };
                list.push(asset.ObjectPath.to_string());
            }
            Ok((maps, others))
        }).await?;
        sinfo!("{} registered asset(s) under /Game/Mods, {} of them map(s)", maps.len() + others.len(), maps.len());
        for map in maps { sinfo!("[map] {map}"); }
        const SAMPLE: usize = 20;
        for asset in others.iter().take(SAMPLE) { sinfo!("[asset] {asset}"); }
        if others.len() > SAMPLE {
            sinfo!("... and {} more non-map asset(s)", others.len() - SAMPLE);
        }
        Ok(())
    }
}
