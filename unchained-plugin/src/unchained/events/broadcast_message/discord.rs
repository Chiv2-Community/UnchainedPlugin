use crate::unchained::events::{
    broadcast::BroadcastMessage, bus::Subscriber, models::GameEvent,
};
use crate::unchained::features::discord::outbound::DiscordOutbox;
use async_trait::async_trait;
use serenity::all::{CreateAllowedMentions, CreateMessage};
use serenity::builder::{CreateEmbed, CreateEmbedFooter};
use std::sync::Arc;

#[derive(Clone)]
pub struct DiscordChat(pub Arc<DiscordOutbox>);

impl DiscordChat {
    pub fn send(&self, message: CreateMessage) {
        self.0.send(message.allowed_mentions(CreateAllowedMentions::new()));
    }
}

impl From<&BroadcastMessage> for CreateMessage {
    fn from(broadcast: &BroadcastMessage) -> Self {
        let message = CreateMessage::new();
        let BroadcastMessage { title, content, fields, footer, color } = broadcast;
        if title.is_none() && fields.is_empty() && footer.is_none() && color.is_none() {
            return match content {
                Some(text) => message.content(text.to_discord()),
                None => message,
            };
        }

        let mut embed = CreateEmbed::new();
        if let Some(title) = title {
            embed = embed.title(title.to_discord());
        }
        if let Some(content) = content {
            embed = embed.description(content.to_discord());
        }
        for (name, value) in fields {
            embed = embed.field(name.to_discord(), value.to_discord(), false);
        }
        if let Some(footer) = footer {
            embed = embed.footer(CreateEmbedFooter::new(footer.to_discord()));
        }
        if let Some(color) = color {
            embed = embed.color(*color);
        }
        message.embed(embed)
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
