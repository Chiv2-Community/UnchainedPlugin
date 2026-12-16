use crate::unchained::commands::Command;
use crate::unchained::events::models::CommandRequest;
use crate::unchained::runtime_modifications::unchained_integration::game_thread::query_game_thread;
use async_trait::async_trait;
use clap::Parser;
use unchained_sdk::Chivalry2::Engine::{EFindName, FAssetData, FName, IAssetRegistry, TArray};

#[unchained_plugin_proc_macros::game_command(
    input(console, discord), discord_role = "admin", name = "listmodmaps",
    about = "Lists mod assets under /Game/Mods in the server or local console"
)]
#[derive(Parser)]
pub struct ListModMapsArgs {}

pub struct ListModMapsCommand;

#[async_trait]
impl Command<ListModMapsArgs> for ListModMapsCommand {
    const GROUP: &'static str = "Mod Management";

    async fn on_unauthorized(&self, _: &CommandRequest) -> Option<String> {
        Some("Use listmodmaps in your console. Discord access requires the admin role.".into())
    }

    async fn execute(&self, _args: ListModMapsArgs, _command: &CommandRequest) -> Result<(), String> {
        const SAMPLE: usize = 20;
        let (maps, others, omitted) = query_game_thread(|| {
            let mut assets = TArray::<FAssetData>::default();
            unsafe {
                let registry = IAssetRegistry::asset_registry_interface()?;
                let path = FName::with_type("/Game/Mods", EFindName::Find);
                if !registry.GetAssetsByPath(path, &mut assets, true, false) {
                    return Err("GetAssetsByPath returned false for /Game/Mods".into());
                }
            }
            let mut maps = Vec::new();
            let mut others = Vec::new();
            let mut omitted = 0usize;
            let world = FName::with_type("World", EFindName::Find);
            for asset in assets.as_slice() {
                if asset.ObjectPath.comparison_index.value == 0 { continue; }
                if asset.AssetClass == world {
                    maps.push(asset.ObjectPath.to_string());
                } else if others.len() < SAMPLE {
                    others.push(asset.ObjectPath.to_string());
                } else {
                    omitted += 1;
                }
            }
            Ok((maps, others, omitted))
        }).await?;
        sinfo!("{} registered asset(s) under /Game/Mods, {} of them map(s)", maps.len() + others.len() + omitted, maps.len());
        for map in maps { sinfo!("[map] {map}"); }
        for asset in others { sinfo!("[asset] {asset}"); }
        if omitted > 0 {
            sinfo!("... and {omitted} more non-map asset(s)");
        }
        Ok(())
    }
}
