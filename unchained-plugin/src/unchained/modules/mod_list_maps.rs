
use crate::unchained::commands::Command;
use crate::unchained::events::models::{CommandRequest, CommandSource, PermissionFlags};
use async_trait::async_trait;
use clap::Parser;

#[derive(Parser, Clone)]
#[command(name = "listmodmaps", about = "Lists mod assets currently known to the Asset Registry under /Game/Mods")]
pub struct ListModMapsArgs {}

pub struct ListModMapsCommand;

#[async_trait]
impl Command<ListModMapsArgs> for ListModMapsCommand {
    fn group(&self) -> String { "Mod Management".into() }
    fn required_permissions(&self) -> PermissionFlags { PermissionFlags::ADMIN }
    // Not gated to a specific source so it also works on a client-hosted
    // listen server / in-game chat, not just a dedicated server console.
    fn required_source(&self) -> Option<CommandSource> { None }
    async fn execute(&self, _args: ListModMapsArgs, _command: &CommandRequest) {
        // Await the game-thread result with a tokio oneshot instead of a blocking
        // mpsc recv: execute() runs on a tokio worker, and a blocking recv() pins
        // that worker (an anti-pattern on a tokio runtime).
        let (tx, rx) = tokio::sync::oneshot::channel();
        sinfo!("Querying the Asset Registry for /Game/Mods on the game thread");

        use crate::unchained::runtime_modifications::unchained_integration::game_thread::run_on_game_thread;
        run_on_game_thread(move || {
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
            };
            let outcome = match assets {
                Ok(assets) => {
                    let mut lines: Vec<String> = Vec::new();
                    let mut map_count = 0usize;
                    for asset in assets.as_slice() {
                        if asset.ObjectPath.comparison_index.value == 0 {
                            continue;
                        }
                        let is_map = asset.AssetClass.to_string() == "World";
                        if is_map {
                            map_count += 1;
                        }
                        lines.push(format!(
                            "[{}] {}",
                            if is_map { "map" } else { "asset" },
                            asset.ObjectPath
                        ));
                    }
                    (
                        Ok(format!(
                            "{} registered asset(s) under /Game/Mods, {} of them map(s)",
                            lines.len(),
                            map_count
                        )),
                        lines,
                    )
                }
                Err(e) => (Err(e), Vec::new()),
            };
            let _ = tx.send(outcome);
        });

        match rx.await {
            Ok((Ok(summary), lines)) => {
                sinfo!("{}", summary);
                for line in lines.iter().filter(|l| l.starts_with("[map]")) {
                    sinfo!("{}", line);
                }
                const SAMPLE: usize = 20;
                let other_count = lines.iter().filter(|l| l.starts_with("[asset]")).count();
                for line in lines.iter().filter(|l| l.starts_with("[asset]")).take(SAMPLE) {
                    sinfo!("{}", line);
                }
                if other_count > SAMPLE {
                    sinfo!("... and {} more non-map asset(s)", other_count - SAMPLE);
                }
            }
            Ok((Err(e), _)) => {
                serror!("Asset Registry query failed: {}", e);
            }
            Err(_) => serror!("Game thread job channel dropped before a result arrived"),
        }
    }
}
