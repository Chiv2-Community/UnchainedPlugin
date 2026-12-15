use crate::unchained::events::bus::Subscriber;
use crate::unchained::events::models::{ChatSource, GameChatMessage, GameEvent, NativeChat};
use crate::unchained::features::discord::{outbound::DiscordOutbox, SharedDiscordConfig};
use unchained_sdk::Chivalry2::TBL::EChatType::EChatType;
use async_trait::async_trait;
use serenity::all::CreateMessage;
use unchained_log4rs::inline::PaletteReference;

// Chat patterns select palette names at runtime from the label and faction
// fields. This helps the system warn when a log4rs config is provided that
// does not define these colors.
inventory::submit! { PaletteReference("team_agatha") }
inventory::submit! { PaletteReference("team_mason") }
inventory::submit! { PaletteReference("team_tenosia") }
inventory::submit! { PaletteReference("team_ffa") }
inventory::submit! { PaletteReference("team_none") }
inventory::submit! { PaletteReference("team_system") }
inventory::submit! { PaletteReference("team_discord") }
inventory::submit! { PaletteReference("team_unknown") }
inventory::submit! { PaletteReference("team_max") }
inventory::submit! { PaletteReference("team_all") }
inventory::submit! { PaletteReference("team_spectator") }

pub struct ChatRelaySubscriber;

impl ChatRelaySubscriber {
    fn log(chat: &GameChatMessage) {
        let source: &'static str = chat.chat_source.into();
        let (kind, target) = match chat.chat_source {
            ChatSource::Native(NativeChat::Player { channel, .. }) => ("player", match channel {
                EChatType::AllSay => "chat_log::all",
                EChatType::TeamSay => "chat_log::team",
                _ => "chat_log",
            }),
            ChatSource::Native(NativeChat::System { channel }) => ("system", match channel {
                _ if chat.sender.is_empty() => "chat_log::system",
                EChatType::AllSay => "chat_log::all",
                _ => "chat_log::system::sender",
            }),
            ChatSource::Discord => ("external", "chat_log::external"),
        };
        let label = chat.chat_label();
        sinfo!(target: target, chat = chat.channel(), faction = chat.faction(), label = label.as_str(),
            chat_kind = kind, source = source, sender = chat.sender.as_str();
            "{}", chat.message);
    }
}

#[async_trait]
impl Subscriber<GameEvent> for ChatRelaySubscriber {
    fn identifier(&self) -> &'static str { "ChatRelaySubscriber" }

    async fn on_event(&mut self, event: &GameEvent) {
        let GameEvent::GameChatMessageEvent(chat) = event else { return };
        Self::log(chat);
        if chat.chat_source == ChatSource::Discord {
            let message = format!("[Discord] {}: {}", chat.sender, chat.message);
            crate::unchained::features::native_chat::send_ingame_message(message, Some(EChatType::AllSay));
        }
    }
}

pub struct DiscordChatSink {
    discord_config: SharedDiscordConfig,
    outbox: DiscordOutbox,
}

impl DiscordChatSink {
    pub fn new(discord_config: SharedDiscordConfig, outbox: DiscordOutbox) -> Self {
        Self {
            discord_config,
            outbox,
        }
    }
}

#[async_trait]
impl Subscriber<GameEvent> for DiscordChatSink {
    fn identifier(&self) -> &'static str { "DiscordChatSink" }

    async fn on_event(&mut self, event: &GameEvent) {
        let GameEvent::GameChatMessageEvent(chat) = event else { return };
        if chat.chat_source == ChatSource::Discord || !chat.is_relayable() {
            return;
        }
        let message = format!("**{}**: {}", chat.sender, chat.message);
        self.outbox.send(
            self.discord_config.general_chat_channel_id,
            CreateMessage::new().content(message),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_log_preserves_raw_chat_and_source_metadata() {
        use unchained_sdk::Chivalry2::TBL::EFaction::EFaction;
        use log4rs::encode::{Encode, writer::simple::SimpleWriter};
        use std::sync::Mutex as StdMutex;
        struct Capture(StdMutex<Vec<serde_json::Value>>);
        static CAPTURE: Capture = Capture(StdMutex::new(Vec::new()));
        impl log::Log for Capture {
            fn enabled(&self, _: &log::Metadata) -> bool { true }
            fn log(&self, record: &log::Record) {
                let text = record.args().to_string();
                if text != "CHAT_TEST\r\nsecond line" { return; }
                let mut bytes = Vec::new();
                log4rs::encode::json::JsonEncoder::new().encode(&mut SimpleWriter(&mut bytes), record).unwrap();
                self.0.lock().unwrap().push(serde_json::from_slice(&bytes).unwrap());
            }
            fn flush(&self) {}
        }
        log::set_logger(&CAPTURE).unwrap();
        log::set_max_level(log::LevelFilter::Trace);
        for (source, sender, target, channel, faction, label) in [
            (ChatSource::Native(NativeChat::Player { channel: EChatType::TeamSay, faction: Some(EFaction::Mason) }), "Player", "chat_log::team", "TeamSay", "Mason", "MASON"),
            (ChatSource::Native(NativeChat::Player { channel: EChatType::AllSay, faction: Some(EFaction::Mason) }), "Player", "chat_log::all", "AllSay", "Mason", "ALL"),
            (ChatSource::Native(NativeChat::Player { channel: EChatType::TeamSay, faction: Some(EFaction::None) }), "Player", "chat_log::team", "TeamSay", "None", "SPECTATOR"),
            (ChatSource::Native(NativeChat::System { channel: EChatType::ServerSay }), "", "chat_log::system", "ServerSay", "System", "SYSTEM"),
            (ChatSource::Native(NativeChat::System { channel: EChatType::ServerSay }), "Console", "chat_log::system::sender", "ServerSay", "System", "SYSTEM"),
            (ChatSource::Native(NativeChat::System { channel: EChatType::AllSay }), "Console", "chat_log::all", "AllSay", "System", "ALL"),
            (ChatSource::Discord, "Player", "chat_log::external", "Global", "Discord", "DISCORD"),
        ] {
            let chat = GameChatMessage {
                chat_source: source, sender: sender.into(), message: "CHAT_TEST\r\nsecond line".into(),
            };
            ChatRelaySubscriber::log(&chat);
            let records = std::mem::take(&mut *CAPTURE.0.lock().unwrap());
            assert_eq!(records.len(), 1);
            let record = &records[0];
            assert_eq!(record["target"], target);
            assert_eq!(record["message"], chat.message);
            let fields = &record["attributes"];
            assert_eq!(fields["sender"], chat.sender);
            assert_eq!(fields["source"], source.to_string());
            assert_eq!(fields["chat"], channel);
            assert_eq!(fields["faction"], faction);
            assert_eq!(fields["label"], label);
            assert!(fields.get("inline_colors").is_none());
        }
    }

}
