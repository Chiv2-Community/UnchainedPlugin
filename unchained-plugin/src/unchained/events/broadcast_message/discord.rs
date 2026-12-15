use crate::unchained::events::{
    broadcast::BroadcastMessage, bus::Subscriber, models::{ChatSource, GameEvent},
};
use crate::unchained::features::discord::outbound::DiscordOutbox;
use async_trait::async_trait;
use serenity::all::{ChannelId, CreateAllowedMentions, CreateMessage};

#[derive(Clone)]
pub struct DiscordChat {
    pub channel: ChannelId,
    pub outbox: DiscordOutbox,
}

impl DiscordChat {
    pub fn send(&self, message: CreateMessage) {
        self.outbox.send(Some(self.channel), message.allowed_mentions(CreateAllowedMentions::new()));
    }
}

#[async_trait]
impl Subscriber<BroadcastMessage> for DiscordChat {
    fn identifier(&self) -> &'static str { "DiscordChat" }

    async fn on_event(&mut self, event: &BroadcastMessage) {
        self.send(event.into());
    }
}

#[async_trait]
impl Subscriber<GameEvent> for DiscordChat {
    fn identifier(&self) -> &'static str { "DiscordChat" }

    async fn on_event(&mut self, event: &GameEvent) {
        let GameEvent::GameChatMessageEvent(chat) = event else { return };
        if chat.chat_source != ChatSource::Discord && chat.is_relayable() {
            self.send(CreateMessage::new().content(format!("**{}**: {}", chat.sender, chat.message)));
        }
    }
}
