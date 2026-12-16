use crate::unchained::commands::Command;
use crate::unchained::events::models::CommandRequest;
use crate::unchained::runtime_modifications::unchained_integration::game_thread::query_game_thread;
use unchained_sdk::Chivalry2::TBL::UTBLSystemLibrary;
use unchained_sdk::Chivalry2::Engine::AsUObject;
use async_trait::async_trait;
use clap::Parser;
use itertools::Itertools;

#[unchained_plugin_proc_macros::game_command(input(server_console), role = "admin", name = "game-info", about = "show game info")]
#[derive(Parser)]
pub struct GameInfoArgs {}

pub struct GameInfoCommand;

#[async_trait]
impl Command<GameInfoArgs> for GameInfoCommand {
    async fn execute(&self, _args: GameInfoArgs, _command: &CommandRequest) -> Result<(), String> {
        query_game_thread(|| {
            let world = crate::globals().world().ok_or("No active world")?;
            let game = unsafe { UTBLSystemLibrary::GetTBLGameMode(world.as_uobject()).as_ref() }
                .ok_or("GameMode was null")?;
            sinfo!("Name:{}", game.server_name);
            sinfo!("MapList:{}", game.maplist.as_slice().iter().join(", "));
            sinfo!("Idle disconnect:{}", game.idle_kick_timer_disconnect);
            sinfo!("Idle spectate:{}", game.idle_kick_timer_spectate);

            let state = unsafe { (*world).game_state.as_ref() }.ok_or("GameState was null")?;
            for player in state.player_array.as_slice() {
                let Some(player) = (unsafe { player.as_ref() }) else {
                    swarn!("PlayerState was null");
                    continue;
                };
                sinfo!("({:?}){}|{}, score: {}, K:{}, A:{}, D:{}, IP:{}",
                    player.base.player_flags,
                    player.base.player_id,
                    player.base.player_name_private,
                    player.player_score,
                    player.kills,
                    player.assists,
                    player.deaths,
                    player.base.saved_network_address,
                );
            }
            Ok(())
        }).await
    }
}
