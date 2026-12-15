use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::features::discord::{outbound::DiscordOutbox, SharedDiscordConfig};
use async_trait::async_trait;
use clap::Parser;
use serenity::all::{CreateAllowedMentions, CreateMessage, RoleId};
use serenity::builder::CreateEmbed;

use crate::unchained::commands::Command;
use crate::unchained::events::models::{AdminAlert, CommandRequest, GameEvent};

#[derive(Clone)]
pub struct AdminAlertModule {
    outbox: DiscordOutbox,
    discord_config: SharedDiscordConfig,
    game_event_publisher: EventPublisher<GameEvent>,
}

impl AdminAlertModule {
    pub fn new(
        outbox: DiscordOutbox,
        discord_config: SharedDiscordConfig,
        game_event_publisher: &EventPublisher<GameEvent>,
    ) -> Self {
        Self {
            outbox,
            discord_config,
            game_event_publisher: game_event_publisher.clone(),
        }
    }
}

#[async_trait]
impl Subscriber<GameEvent> for AdminAlertModule {
    fn identifier(&self) -> &'static str {
        "AdminAlertSubscriber"
    }

    async fn on_event(&mut self, event: &GameEvent) {
        if let GameEvent::AdminAlertEvent(alert) = event {
            let config = self.discord_config;
            let mut msg = CreateMessage::new().embed(
                CreateEmbed::new()
                    .title("🚨 Admin Alert".to_string())
                    .description(format!(
                        "`{}` reports: *\"{}\"*",
                        alert.reporter, alert.reason
                    )),
            );

            if config.mention_on_admin {
                if let Some(role_id) = config.moderator_mention_role_id.map(RoleId::new) {
                    msg = msg
                        .allowed_mentions(CreateAllowedMentions::default().roles(vec![role_id]))
                        .content(format!("<@&{}> ", role_id));
                } else {
                    swarn!("Cannot mention moderators: --discord-moderator-mention-role-id is not set.");
                }
            }

            self.outbox.send(config.admin_notification_channel_id, msg);
        }
    }
}

#[unchained_plugin_proc_macros::game_command(input(any), name = "admin-alert", about = "Notify the admins in discord")]
#[derive(Parser, Clone)]
pub struct AdminAlertArgs {
    #[arg(trailing_var_arg = true)]
    pub message: Vec<String>,
}

#[async_trait]
impl Command<AdminAlertArgs> for AdminAlertModule {
    async fn execute(&self, args: AdminAlertArgs, command: &CommandRequest) -> Result<(), String> {
        self.game_event_publisher
            .publish(GameEvent::AdminAlertEvent(AdminAlert {
                reporter: command.actor.display_name.clone(),
                reason: args.message.join(" "),
            }));
        Ok(())
    }
}
