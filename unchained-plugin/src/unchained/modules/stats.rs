use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;
use async_trait::async_trait;
use clap::Parser;
use itertools::Itertools;
use crate::unchained::events::broadcast::{BroadcastMessage, RichText};
use crate::unchained::events::bus::{EventPublisher, Subscriber};

use crate::unchained::commands::Command;
use crate::unchained::events::models::{CommandRequest, GameEvent, Kill};

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Stats {
    total_kills: HashMap<String, u32>,
    #[serde(skip)]
    match_kills: HashMap<String, u32>,
    #[serde(skip)]
    streaks: HashMap<String, u32>,
    #[serde(skip)]
    storage_path: Option<PathBuf>,
    #[serde(skip)]
    dirty: bool,
}

impl Stats {
    fn load(path: &Path) -> anyhow::Result<Self> {
        let mut stats: Self = match std::fs::read(path) {
            Ok(data) => serde_json::from_slice(&data)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e.into()),
        };
        stats.storage_path = Some(std::path::absolute(path)?);
        Ok(stats)
    }

    fn save(&mut self) -> anyhow::Result<()> {
        let Some(path) = &self.storage_path else { return Ok(()) };
        if !self.dirty { return Ok(()); }
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.persist(path)?;
        self.dirty = false;
        Ok(())
    }

    fn record(&mut self, kill: &Kill) -> Option<BroadcastMessage> {
        let player = &kill.killer.name;
        *self.total_kills.entry(player.clone()).or_default() += 1;
        *self.match_kills.entry(player.clone()).or_default() += 1;
        self.dirty = true;
        self.streaks.remove(&kill.victim.name);
        let streak = self.streaks.entry(player.clone()).or_default();
        *streak += 1;
        let (message, color) = match *streak {
            5 => ("is on a Killing Spree!", 0x3498db),
            10 => ("is UNSTOPPABLE!", 0x9b59b6),
            15 => ("is GODLIKE!", 0xe74c3c),
            20 => ("is a LEGENDARY WARRIOR!", 0xf1c40f),
            _ => return None,
        };
        Some(BroadcastMessage::new().title("⚔️ Killstreak")
            .content(crate::rich_text!("**{}** {}", player, message)).color(color))
    }

    fn leaderboard(&self) -> RichText {
        if self.total_kills.is_empty() {
            return "The history books are empty. No kills recorded yet!".into();
        }

        let leaders = self.total_kills.iter()
            .k_smallest_by(5, |a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        let mut message = format!("{:<4} {:<20} {:<10}\n{}\n", "#", "Player", "Kills", "-".repeat(36));
        for (i, (name, kills)) in leaders.enumerate() {
            message.push_str(&format!("{:<4} {:<20.18} {:<10}\n", i + 1, name, kills));
        }

        crate::rich_text!("🏆 **All-Time Top 5 Killers** 🏆\n{}", message)
    }
}

#[derive(Clone)]
pub struct StatsTrackerSubscriber {
    state: Arc<Mutex<Stats>>,
    broadcaster: EventPublisher<BroadcastMessage>,
}

impl StatsTrackerSubscriber {
    pub(crate) fn register_commands(&self, commands: &crate::unchained::modules::command::CommandSubscriber) {
        commands.register::<_, TopArgs>(self.clone());
        commands.register::<_, MyStatsArgs>(self.clone());
    }

    pub fn new(path: impl AsRef<Path>, broadcaster: &EventPublisher<BroadcastMessage>) -> Self {
        let stats = Stats::load(path.as_ref()).unwrap_or_else(|error| {
            swarn!("Cannot load {}: {error}. Keeping stats in memory only.", path.as_ref().display());
            Stats::default()
        });
        Self { state: Arc::new(Mutex::new(stats)), broadcaster: broadcaster.clone() }
    }
}

#[async_trait]
impl Subscriber<GameEvent> for StatsTrackerSubscriber {
    async fn on_event(&mut self, event: &GameEvent) {
        match event {
            GameEvent::KillEvent(kill) => {
                if let Some(message) = self.state.lock().await.record(kill) {
                    self.broadcaster.publish(message);
                }
            }
            GameEvent::MatchEndEvent(_) | GameEvent::MapChangeEvent(_) | GameEvent::ServerRestartEvent => {
                let mut stats = self.state.lock().await;
                if matches!(event, GameEvent::MatchEndEvent(_)) {
                    if let Some((name, kills)) = stats.match_kills.iter().max_by_key(|(_, kills)| *kills) {
                        let unit = if *kills == 1 { "kill" } else { "kills" };
                        self.broadcaster.publish(crate::rich_text!(
                            "🌟 **MVP:** {} with {} {}!", name, kills, unit
                        ).into());
                    }
                }
                stats.match_kills.clear();
                if !stats.dirty { return; }
                drop(stats);
                let state = self.state.clone();
                tokio::task::spawn_blocking(move || {
                    if let Err(error) = state.blocking_lock().save() {
                        serror!("Failed to save stats: {error}");
                    }
                });
            }
            _ => {}
        }
    }
}

#[unchained_plugin_proc_macros::game_command(input(any), name = "top", about = "Show the top 5 killers")]
#[derive(Parser)]
pub struct TopArgs {}

#[async_trait]
impl Command<TopArgs> for StatsTrackerSubscriber {
    async fn execute(&self, _args: TopArgs, _command: &CommandRequest) -> Result<(), String> {
        let state = self.state.lock().await;
        self.broadcaster.publish(state.leaderboard().into());
        Ok(())
    }
}

#[unchained_plugin_proc_macros::game_command(input(any), name = "mystats", about = "Show your total kills")]
#[derive(Parser)]
pub struct MyStatsArgs {}

#[async_trait]
impl Command<MyStatsArgs> for StatsTrackerSubscriber {
    async fn execute(&self, _: MyStatsArgs, command: &CommandRequest) -> Result<(), String> {
        let state = self.state.lock().await;
        let player = &command.actor.display_name;
        let total = state.total_kills.get(player).unwrap_or(&0);
        self.broadcaster.publish(crate::rich_text!(
            "📊 **{}**, you have **{}** total kills.", player, total
        ).into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::events::combat::{CombatActor, DamageSource};
    use crate::unchained::modules::command::CommandSubscriber;
    use crate::unchained::test_utils::{mock_actor, mock_command_request};

    fn kill(player: &str) -> GameEvent {
        GameEvent::KillEvent(Kill {
            killer: CombatActor::new(player.into(), false),
            victim: CombatActor::new("Bot".into(), true),
            other_killers: vec![],
            kill_reason: "Damage",
            random_seed: 0,
            dead_character_id: 0,
            attach_to_projectile: false,
            damage: DamageSource { amount: 50.0, source: "Test".into(), attack_type: "Damage" },
        })
    }

    #[test]
    fn leaderboard_breaks_ties_by_name_at_the_cutoff() {
        let mut stats = Stats::default();
        for (name, kills) in [("Zed", 9), ("Bob", 5), ("Ada", 5), ("Dan", 5), ("Eve", 5), ("Cal", 5)] {
            stats.total_kills.insert(name.into(), kills);
        }
        let text = stats.leaderboard().to_plain_text();
        let names: Vec<_> = text.lines().skip(3).map(|row| row.split_whitespace().nth(1).unwrap()).collect();
        assert_eq!(names, ["Zed", "Ada", "Bob", "Cal", "Dan"]);
    }

    #[test]
    fn commands_and_streaks_share_kills_but_only_totals_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stats.json");
        let player = "12345678901234567😀";
        std::fs::write(&path, format!(r#"{{"total_kills":{{"{player}":37}}}}"#)).unwrap();
        // Dropping the runtime waits for the map-change save.
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            let (broadcast, mut messages) = EventPublisher::channel();
            let (publisher, _) = EventPublisher::channel();
            let mut commands = CommandSubscriber::new(&broadcast, &publisher);
            let mut tracker = StatsTrackerSubscriber::new(&path, &broadcast);
            tracker.register_commands(&commands);
            for _ in 0..5 { tracker.on_event(&kill(player)).await; }
            assert!(messages.try_recv().unwrap().to_plain_text().contains("Killing Spree"));
            for name in ["top", "mystats"] {
                let req = mock_command_request(mock_actor(player), name, vec![]);
                commands.on_event(&GameEvent::CommandRequestEvent(req)).await;
                let text = messages.try_recv().unwrap().to_plain_text();
                assert!(text.contains(player) && text.contains("42"), "{text}");
            }
            tracker.on_event(&GameEvent::MapChangeEvent("NewMap".into())).await;
        });
        let saved = Stats::load(&path).unwrap();
        assert_eq!(saved.total_kills[player], 42);
        assert!(saved.streaks.is_empty());
    }

    #[tokio::test]
    async fn match_end_reports_only_this_match_and_attacks_do_not_count_as_kills() {
        use crate::unchained::events::models::{Attack, MatchEnd};
        let dir = tempfile::tempdir().unwrap();
        let (broadcast, mut messages) = EventPublisher::channel();
        let mut tracker = StatsTrackerSubscriber::new(dir.path().join("stats.json"), &broadcast);
        let end = GameEvent::MatchEndEvent(MatchEnd {
            winner_team: "Mason".into(), final_score: "3-1".into(),
        });
        tracker.on_event(&kill("Alice")).await;
        tracker.on_event(&end).await;
        assert!(messages.try_recv().unwrap().to_plain_text().contains("Alice with 1 kill!"));
        tracker.on_event(&GameEvent::AttackEvent(Attack {
            attacker: "Bob".into(), attack_type: "Slash".into(), was_parried: true,
        })).await;
        tracker.on_event(&end).await;
        assert!(messages.try_recv().is_err());
    }

    #[tokio::test]
    async fn unreadable_stats_are_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stats.json");
        std::fs::write(&path, "broken").unwrap();
        let (broadcast, _) = EventPublisher::channel();
        let mut tracker = StatsTrackerSubscriber::new(&path, &broadcast);
        tracker.on_event(&kill("Player")).await;
        tracker.state.lock().await.save().unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "broken");
    }
}
