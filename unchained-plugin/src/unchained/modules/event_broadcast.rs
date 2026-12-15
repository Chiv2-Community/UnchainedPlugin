use async_trait::async_trait;
use crate::unchained::events::broadcast::BroadcastMessage;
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
            pending_joins: PresenceBatch::new(PresenceAction::Joined),
            pending_leaves: PresenceBatch::new(PresenceAction::Left),
            broadcaster: broadcaster.clone(),
            server_started: false,
        }
    }
}

struct PresenceBatch {
    action: PresenceAction,
    first: String,
    count: usize,
}

impl PresenceBatch {
    fn new(action: PresenceAction) -> Self {
        Self { action, first: String::new(), count: 0 }
    }

    fn push(&mut self, name: &str) -> Option<BroadcastMessage> {
        if self.count == 0 {
            self.first.clear();
            self.first.push_str(name);
        }
        self.count += 1;
        if self.count == MAX_BATCH_SIZE { self.take() } else { None }
    }

    fn take(&mut self) -> Option<BroadcastMessage> {
        let others = std::mem::take(&mut self.count).checked_sub(1)?;
        let first = &self.first;
        let message = match (self.action, others) {
            (PresenceAction::Joined, 0) => crate::rich_text!("📥 **{}** joined the fray.", first),
            (PresenceAction::Left, 0) => crate::rich_text!("📤 **{}** left the battle.", first),
            (PresenceAction::Joined, _) => crate::rich_text!("📥 **{}** and **{}** others have joined the battle!", first, others),
            (PresenceAction::Left, _) => crate::rich_text!("📤 **{}** and **{}** others have left the battle!", first, others),
        };
        Some(message.into())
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
        let message = match event {
            GameEvent::JoinEvent(name) => self.pending_joins.push(name),
            GameEvent::LeaveEvent(name) => self.pending_leaves.push(name),
            GameEvent::MapChangeEvent(url) => {
                let name = url.rsplit('/').next().unwrap_or(url);
                let (title, body) = if self.server_started {
                    ("🗺️ Map Change", format!("Starting match on {name}."))
                } else {
                    self.server_started = true;
                    ("🚀️ Server Started", format!("Map {name}."))
                };
                Some(BroadcastMessage::new().title(title).content(body).color(0x5865F2))
            }
            GameEvent::MatchEndEvent(result) => Some(BroadcastMessage::new()
                .title("🏁 Match Ended")
                .field("Winner", result.winner_team.as_str())
                .field("Score", result.final_score.as_str())
                .color(0x5865F2)),
            GameEvent::ServerRestartEvent => Some(BroadcastMessage::new()
                .title("🔄 Server Restart")
                .content("Server is restarting")
                .color(0xE67E22)),
            _ => None,
        };
        if let Some(message) = message {
            self.broadcaster.publish(message);
        }
    }

    async fn on_tick(&mut self) {
        for batch in [&mut self.pending_joins, &mut self.pending_leaves] {
            if let Some(message) = batch.take() {
                self.broadcaster.publish(message);
            }
        }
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
        let mut batch = PresenceBatch::new(action);
        for name in ["Alice", "Bob"].into_iter().take(count) { batch.push(name); }
        let text = batch.take().unwrap().content.unwrap();
        assert_eq!(text.to_discord(), expected);
    }

    #[tokio::test]
    async fn full_batch_flushes_immediately_and_keeps_the_next_player_for_the_tick() {
        let (broadcaster, mut receiver) = EventPublisher::channel();
        let mut subscriber = EventBroadcastSubscriber::new(&broadcaster);
        for i in 0..11 {
            subscriber.on_event(&GameEvent::JoinEvent(format!("Player{i}"))).await;
        }
        assert_eq!(receiver.try_recv().unwrap().to_plain_text(), "📥 Player0 and 9 others have joined the battle!");
        assert!(receiver.try_recv().is_err());
        subscriber.on_tick().await;
        assert_eq!(receiver.try_recv().unwrap().to_plain_text(), "📥 Player10 joined the fray.");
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
