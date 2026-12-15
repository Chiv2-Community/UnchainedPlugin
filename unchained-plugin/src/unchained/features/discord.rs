use crate::unchained::events::broadcast_message::discord::DiscordChat;
use crate::unchained::events::models::{
    ActorIdentity, ChatSource, CommandActor, CommandSource, GameChatMessage, GameEvent,
};
use crate::unchained::features::events::EVENT_SYSTEM;
use crate::unchained::features::tokio_runtime::TOKIO_RUNTIME;
use crate::unchained::modules::discord::admin_alert::AdminAlertModule;
use crate::unchained::modules::discord::dashboard::DashboardSubscriber;
use crate::unchained::modules::discord::event_log::EventLogSubscriber;
use crate::unchained::tools::command_parser::parse_command;
use serenity::all::{ChannelId, Context, GatewayIntents, Message, RoleId};
use serenity::client::ClientBuilder;
use serenity::client::EventHandler as DiscordHandler;
use serenity::http::{HttpBuilder, RatelimitInfo};
use std::sync::{Arc, Once};
use std::time::Duration;

pub mod outbound;
mod diagnostics;

fn http_client(timeout: Duration) -> discord_http::Result<discord_http::Client> {
    discord_http::Client::builder()
        .use_native_tls()
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .retry(diagnostics::response_policy(diagnostics::log_http))
        .build()
}

#[derive(Default)]
pub struct DiscordConfig {
    pub bot_token: String,
    pub moderator_mention_role_id: Option<u64>,
    pub role_map: Vec<(std::num::NonZeroU64, String)>,
    pub dashboard_channel_id: Option<ChannelId>,
    pub general_chat_channel_id: Option<ChannelId>,
    pub admin_notification_channel_id: Option<ChannelId>,
    pub event_log_channel_id: Option<ChannelId>,
    pub mention_on_admin: bool,
}

impl DiscordConfig {
    fn actor(&self, user_id: u64, channel_id: u64, username: String, user_roles: &[RoleId]) -> CommandActor {
        let roles = self.role_map.iter()
            .filter(|(id, _)| user_roles.contains(&RoleId::new(id.get())))
            .map(|(_, role)| role.clone())
            .collect();
        CommandActor {
            display_name: username,
            identity: ActorIdentity::DiscordUser { user_id, channel_id, roles },
        }
    }

    fn admin_mention(&self) -> Option<RoleId> {
        if !self.mention_on_admin {
            return None;
        }
        let Some(id) = self.moderator_mention_role_id.filter(|id| *id != 0) else {
            swarn!("Cannot mention moderators: set --discord-moderator-mention-role-id.");
            return None;
        };
        Some(RoleId::new(id))
    }
}

pub fn initialize_discord_system(config: DiscordConfig) {
    static START: Once = Once::new();
    START.call_once(|| {
        TOKIO_RUNTIME.spawn(run(Arc::new(config)));
    });
}

async fn run(config: Arc<DiscordConfig>) {
    let intents = GatewayIntents::non_privileged() | GatewayIntents::MESSAGE_CONTENT;
    // Bound network requests, not Serenity's rate-limit sleeps. Cancelling a
    // rate-limit wait and retrying could bypass Discord's required backoff.
    let http_client = match http_client(Duration::from_secs(30)) {
        Ok(client) => client,
        Err(error) => {
            swarn!("Failed to create Discord HTTP client: {}", error);
            return;
        }
    };
    let http = HttpBuilder::new(&config.bot_token)
        .client(http_client)
        .build();
    let mut client = match ClientBuilder::new_with_http(http, intents)
        .event_handler_arc(config.clone())
        .await
    {
        Ok(c) => c,
        Err(e) => {
            swarn!("Failed to create Discord client: {}", e);
            return;
        }
    };

    register_discord_subscribers(&config, client.http.clone()).await;

    if let Err(e) = client.start().await {
        swarn!("Discord bot error: {}", e);
    }
}

async fn register_discord_subscribers(config: &DiscordConfig, http: Arc<serenity::all::Http>) {
    let mut outbox = outbound::outboxes(http);
    let game = &EVENT_SYSTEM.game_event_bus;
    let messages = &EVENT_SYSTEM.message_broadcast_event_bus;

    if let Some(channel) = config.general_chat_channel_id {
        let chat = DiscordChat(outbox(channel));
        game.subscribe(chat.clone()).await;
        messages.subscribe(chat.clone()).await;
    } else {
        swarn!("Discord chat relay disabled: no general chat channel configured.");
    }

    EVENT_SYSTEM.command_subscriber.set_discord_channels(
        [config.general_chat_channel_id, config.admin_notification_channel_id]
            .into_iter().flatten().map(|id| (id.get(), DiscordChat(outbox(id)))).collect()
    );

    if let Some(channel) = config.admin_notification_channel_id {
        let alerts = AdminAlertModule {
            outbox: outbox(channel),
            mention: config.admin_mention(),
            events: EVENT_SYSTEM.game_event_publisher.clone(),
        };
        if game.subscribe(alerts.clone()).await {
            EVENT_SYSTEM.command_subscriber.register(alerts);
        }
    } else {
        swarn!("Discord admin alert subscriber not registered because admin notification channel is not configured.");
    }

    if let Some(channel) = config.dashboard_channel_id {
        game.subscribe(DashboardSubscriber::new(outbox(channel))).await;
    } else {
        swarn!("Discord dashboard subscriber not registered because dashboard channel is not configured.");
    }

    if let Some(channel) = config.event_log_channel_id {
        game.subscribe(EventLogSubscriber(outbox(channel))).await;
    } else {
        swarn!("Discord event log subscriber not registered because event log channel is not configured.");
    }
}

#[async_trait::async_trait]
impl DiscordHandler for DiscordConfig {
    async fn ratelimit(&self, info: RatelimitInfo) {
        // Do not log request paths, headers, tokens, or message contents.
        swarn!(
            "Discord rate-limit wait: {:?}, limit {}, global {}",
            info.timeout,
            info.limit,
            info.global
        );
    }

    async fn ready(&self, _: Context, ready: serenity::model::gateway::Ready) {
        sinfo!("Discord bot user '{}' is connected!", ready.user.name);
    }

    async fn message(&self, _ctx: Context, msg: Message) {
        if msg.author.bot {
            return;
        }

        let is_known_channel = self.general_chat_channel_id == Some(msg.channel_id)
            || self.admin_notification_channel_id == Some(msg.channel_id);

        if !is_known_channel {
            return;
        }

        if let Some(content) = msg.content.strip_prefix('!') {
            let Some(command) = parse_command(content) else {
                return;
            };

            let user_roles = msg
                .member
                .as_ref()
                .map(|m| m.roles.as_slice())
                .unwrap_or_default();
            let actor = self.actor(msg.author.id.get(), msg.channel_id.get(), msg.author.name, user_roles);

            EVENT_SYSTEM.game_event_publisher
                .publish(GameEvent::CommandRequestEvent(command.into_request(actor, CommandSource::Discord)));
        } else if self.general_chat_channel_id == Some(msg.channel_id) {
            EVENT_SYSTEM.game_event_publisher
                .publish(GameEvent::GameChatMessageEvent(GameChatMessage {
                    chat_source: ChatSource::Discord,
                    sender: msg.author.name,
                    message: msg.content,
                }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_subscribers_in_the_same_channel_share_an_outbox() {
        let http = HttpBuilder::new("unused").build();
        let mut outbox = outbound::outboxes(Arc::new(http));
        let chat = outbox(ChannelId::new(1));
        let logs = outbox(ChannelId::new(2));
        let alerts = outbox(ChannelId::new(1));
        assert!(Arc::ptr_eq(&chat, &alerts));
        assert!(!Arc::ptr_eq(&chat, &logs));
    }

    #[tokio::test]
    async fn stalled_http_request_times_out_without_waiting_five_minutes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted, connected) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (_socket, _) = listener.accept().await.unwrap();
            let _ = accepted.send(());
            std::future::pending::<()>().await;
        });
        let client = http_client(Duration::from_millis(100)).unwrap();
        let request =
            tokio::spawn(async move { client.get(format!("http://{address}/")).send().await });
        tokio::time::timeout(Duration::from_secs(2), connected)
            .await
            .expect("local test connection must complete")
            .unwrap();
        let error = tokio::time::timeout(Duration::from_secs(2), request)
            .await
            .expect("request timeout must bound a stalled HTTP response")
            .unwrap()
            .unwrap_err();
        assert!(error.is_timeout(), "{error}");
        server.abort();
        let _ = server.await;
    }

    #[test_case::test_case(&[7], &[]; "notification role grants nothing")]
    #[test_case::test_case(&[8], &["admin"]; "admin does not imply moderator")]
    #[test_case::test_case(&[8, 9], &["admin", "referee", "scorekeeper"]; "all matching mappings")]
    #[test_case::test_case(&[], &[]; "no roles")]
    fn discord_actor_roles(roles: &[u64], expected: &[&str]) {
        use std::num::NonZeroU64;
        let config = DiscordConfig {
            moderator_mention_role_id: Some(7),
            role_map: vec![
                (NonZeroU64::new(8).unwrap(), "admin".into()),
                (NonZeroU64::new(9).unwrap(), "referee".into()),
                (NonZeroU64::new(9).unwrap(), "scorekeeper".into()),
            ],
            ..Default::default()
        };
        let roles = roles.iter().map(|id| RoleId::new(*id)).collect::<Vec<_>>();
        let actor = config.actor(1, 2, "Player".into(), &roles);
        assert!(matches!(actor.identity, ActorIdentity::DiscordUser { roles, .. } if roles == expected));
    }
}
