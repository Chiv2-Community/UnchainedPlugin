use async_trait::async_trait;
use crate::unchained::events::broadcast::{BroadcastMessage, RichText};
use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::events::models::GameEvent;

const MAX_BATCH_SIZE: usize = 10;

pub struct EventBroadcastSubscriber {
    pending_joins: PresenceBatch,
    pending_leaves: PresenceBatch,
    broadcaster: EventPublisher<BroadcastMessage>,
    server_started: bool,
}

impl EventBroadcastSubscriber {
    pub fn new(broadcaster: &EventPublisher<BroadcastMessage>) -> Self {
        Self {
            pending_joins: PresenceBatch::default(),
            pending_leaves: PresenceBatch::default(),
            broadcaster: broadcaster.clone(),
            server_started: false,
        }
    }

    fn flush_presence(&mut self, action: PresenceAction) {
        let pending = match action {
            PresenceAction::Joined => &mut self.pending_joins,
            PresenceAction::Left => &mut self.pending_leaves,
        };
        if let Some(message) = pending.take(action) {
            self.broadcaster.publish(message.into());
        }
    }
}

#[derive(Default)]
struct PresenceBatch {
    first: String,
    count: usize,
}

impl PresenceBatch {
    fn push(&mut self, name: &str) -> bool {
        if self.count == 0 {
            self.first.clear();
            self.first.push_str(name);
        }
        self.count += 1;
        self.count >= MAX_BATCH_SIZE
    }

    fn take(&mut self, action: PresenceAction) -> Option<RichText> {
        if self.count == 0 { return None; }
        let others = std::mem::take(&mut self.count) - 1;
        let first = &self.first;
        Some(match (action, others) {
            (PresenceAction::Joined, 0) => crate::rich_text!("📥 **{}** joined the fray.", first),
            (PresenceAction::Left, 0) => crate::rich_text!("📤 **{}** left the battle.", first),
            (PresenceAction::Joined, _) => crate::rich_text!("📥 **{}** and **{}** others have joined the battle!", first, others),
            (PresenceAction::Left, _) => crate::rich_text!("📤 **{}** and **{}** others have left the battle!", first, others),
        })
    }
}

#[derive(Debug, Clone, Copy)]
enum PresenceAction {
    Joined,
    Left,
}

#[async_trait]
impl Subscriber<GameEvent> for EventBroadcastSubscriber {
    async fn on_event(&mut self, event: &GameEvent) {
        match event {
            GameEvent::JoinEvent(name) => {
                if self.pending_joins.push(name) { self.flush_presence(PresenceAction::Joined); }
            }
            GameEvent::LeaveEvent(name) => {
                if self.pending_leaves.push(name) { self.flush_presence(PresenceAction::Left); }
            }
            GameEvent::MapChangeEvent(url) => {
                let name = url.rsplit('/').next().unwrap_or(url);
                let (title, body) = if self.server_started {
                    ("🗺️ Map Change", format!("Starting match on {name}."))
                } else {
                    self.server_started = true;
                    ("🚀️ Server Started", format!("Map {name}."))
                };
                self.broadcaster.publish(BroadcastMessage::new().title(title).content(body).color(0x5865F2));
            }
            GameEvent::MatchEndEvent(result) => {
                self.broadcaster.publish(
                    BroadcastMessage::new()
                        .title("🏁 Match Ended")
                        .field("Winner", result.winner_team.as_str())
                        .field("Score", result.final_score.as_str())
                        .color(0x5865F2)
                );
            }
            GameEvent::ServerRestartEvent => {
                self.broadcaster.publish(
                    BroadcastMessage::new()
                        .title("🔄 Server Restart")
                        .content("Server is restarting")
                        .color(0xE67E22)
                );
            }
            _ => {}
        }
    }

    async fn on_tick(&mut self) {
        self.flush_presence(PresenceAction::Joined);
        self.flush_presence(PresenceAction::Left);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case::test_case(1, PresenceAction::Joined, "📥 **Alice** joined the fray."; "single_join")]
    #[test_case::test_case(1, PresenceAction::Left, "📤 **Alice** left the battle."; "single_leave")]
    #[test_case::test_case(2, PresenceAction::Joined, "📥 **Alice** and **1** others have joined the battle!"; "batch_join")]
    #[test_case::test_case(2, PresenceAction::Left, "📤 **Alice** and **1** others have left the battle!"; "batch_leave")]
    fn presence_templates_preserve_text_and_emphasis(count: usize, action: PresenceAction, expected: &str) {
        let mut batch = PresenceBatch::default();
        for name in ["Alice", "Bob"].into_iter().take(count) { batch.push(name); }
        let text = batch.take(action).unwrap();
        assert_eq!(text.to_discord(), expected);
    }

    #[tokio::test]
    async fn tick_flushes_joins_then_leaves_without_repeating_them() {
        let (broadcaster, mut receiver) = EventPublisher::channel();
        let mut subscriber = EventBroadcastSubscriber::new(&broadcaster);
        subscriber.on_event(&GameEvent::JoinEvent("Alice".into())).await;
        subscriber.on_event(&GameEvent::LeaveEvent("Bob".into())).await;
        subscriber.on_tick().await;
        for expected in ["📥 **Alice** joined the fray.", "📤 **Bob** left the battle."] {
            let message = receiver.try_recv().unwrap();
            assert_eq!(message.content.unwrap().to_discord(), expected);
        }
        subscriber.on_tick().await;
        assert!(receiver.try_recv().is_err());
    }
}
