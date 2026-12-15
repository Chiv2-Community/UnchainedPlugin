use crate::unchained::events::{
    broadcast::BroadcastMessage, bus::Subscriber, models::GameEvent,
};
use crate::unchained::features::discord::outbound::DiscordOutbox;
use async_trait::async_trait;
use serenity::all::{CreateAllowedMentions, CreateMessage};
use std::sync::Arc;

#[derive(Clone)]
pub struct DiscordChat(pub Arc<DiscordOutbox>);

impl DiscordChat {
    pub fn send(&self, message: CreateMessage) {
        self.0.send(message.allowed_mentions(CreateAllowedMentions::new()));
    }
}

#[async_trait]
impl Subscriber<BroadcastMessage> for DiscordChat {
    async fn on_event(&mut self, event: &BroadcastMessage) {
        self.send(event.into());
    }
}

#[async_trait]
impl Subscriber<GameEvent> for DiscordChat {
    async fn on_event(&mut self, event: &GameEvent) {
        let GameEvent::GameChatMessageEvent(chat) = event else { return };
        if chat.is_public_player_chat() {
            self.send(CreateMessage::new().content(format!("**{}**: {}", chat.sender, chat.message)));
        }
    }
}
