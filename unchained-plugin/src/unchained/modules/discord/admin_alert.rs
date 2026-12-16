use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::features::discord::outbound::DiscordOutbox;
use std::sync::Arc;
use async_trait::async_trait;
use clap::Parser;
use serenity::all::{CreateAllowedMentions, CreateMessage, RoleId};
use serenity::builder::CreateEmbed;

use crate::unchained::commands::Command;
use crate::unchained::events::models::{AdminAlert, CommandRequest, GameEvent};

#[derive(Clone)]
pub struct AdminAlertModule {
    pub outbox: Arc<DiscordOutbox>,
    pub mention: Option<RoleId>,
    pub events: EventPublisher<GameEvent>,
}

#[async_trait]
impl Subscriber<GameEvent> for AdminAlertModule {
    async fn on_event(&mut self, event: &GameEvent) {
        if let GameEvent::AdminAlertEvent(alert) = event {
            let mut msg = CreateMessage::new().embed(
                CreateEmbed::new()
                    .title("🚨 Admin Alert")
                    .description(format!(
                        "`{}` reports: *\"{}\"*",
                        alert.reporter, alert.reason
                    )),
            );

            if let Some(role) = self.mention {
                msg = msg.allowed_mentions(CreateAllowedMentions::new().roles([role]))
                    .content(format!("<@&{role}> "));
            }
            self.outbox.send(msg);
        }
    }
}

#[unchained_plugin_proc_macros::game_command(input(any), name = "admin-alert", about = "Notify the admins in discord")]
#[derive(Parser)]
pub struct AdminAlertArgs {
    #[arg(trailing_var_arg = true)]
    pub message: Vec<String>,
}

#[async_trait]
impl Command<AdminAlertArgs> for AdminAlertModule {
    async fn execute(&self, args: AdminAlertArgs, command: &CommandRequest) -> Result<(), String> {
        self.events
            .publish(GameEvent::AdminAlertEvent(AdminAlert {
                reporter: command.actor.display_name.clone(),
                reason: args.message.join(" "),
            }));
        Ok(())
    }
}
