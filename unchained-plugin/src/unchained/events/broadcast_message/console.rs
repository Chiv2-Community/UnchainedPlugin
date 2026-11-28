use async_trait::async_trait;
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::Subscriber;

pub struct ConsoleChatBroadcastSubscriber;

#[async_trait]
impl Subscriber<BroadcastMessage> for ConsoleChatBroadcastSubscriber {
    fn identifier(&self) -> &'static str {
        "ConsoleChatBroadcastSubscriber"
    }

    async fn on_event(&mut self, event: &BroadcastMessage) {
        let message = event.to_plain_text();
        for line in message.lines() {
            strace!("[BROADCAST] {}", line);
        }
    }
}
