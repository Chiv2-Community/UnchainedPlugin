use crate::unchained::events::bus::Subscriber;
use crate::unchained::events::models::GameEvent;
use serenity::all::CreateEmbed;
use crate::unchained::features::discord::outbound::DiscordOutbox;
use std::sync::Arc;
use async_trait::async_trait;
#[cfg(feature = "server_registration")]
use itertools::Itertools;
use std::time::{Duration, Instant};

pub struct DashboardSubscriber {
    player_count: u32,
    max_players: u32,
    current_map: String,
    header: CreateEmbed,
    next_refresh: Option<Instant>,
    outbox: Arc<DiscordOutbox>,
}

impl DashboardSubscriber {
    pub fn new(outbox: Arc<DiscordOutbox>) -> Self {
        Self {
            player_count: 0,
            max_players: 0,
            current_map: "Loading...".to_string(),
            header: CreateEmbed::new().title("🛡️ Unchained Server"),
            next_refresh: None,
            outbox,
        }
    }
}

#[async_trait]
impl Subscriber<GameEvent> for DashboardSubscriber {
    async fn on_event(&mut self, event: &GameEvent) {
        match event {
            GameEvent::JoinEvent(_) => self.player_count += 1,
            GameEvent::LeaveEvent(_) => self.player_count = self.player_count.saturating_sub(1),
            GameEvent::MapChangeEvent(url) => self.current_map.clone_from(url),
            #[cfg(feature = "server_registration")]
            GameEvent::ServerStatusEvent(status) => {
                self.player_count = status.player_count.max(0) as u32;
                self.max_players = status.max_players.max(0) as u32;
                self.current_map.clone_from(&status.current_map);
                let mods = if status.active_mods.is_empty() {
                    "None".into()
                } else {
                    status.active_mods.iter()
                        .map(|m| format!("{} *({})*", m.name, m.version))
                        .join("\n- ")
                };
                self.header = CreateEmbed::new()
                    .title(format!("🛡️ {}", status.name))
                    .description(&status.description)
                    .field("Active Mods", mods, false);
            }
            _ => return,
        }
        self.next_refresh = None;
    }

    async fn on_tick(&mut self) {
        if self.next_refresh.is_some_and(|deadline| Instant::now() < deadline) {
            return;
        }

        self.outbox.dashboard(self.header.clone()
            .color(0x2B2D31)
            .field("Map", &self.current_map, true)
            .field("Players", format!("{}/{}", self.player_count, self.max_players), true));

        self.next_refresh = Some(Instant::now() + Duration::from_secs(30));
    }
}
