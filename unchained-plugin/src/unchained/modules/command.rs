//! The command subscriber is the central hub for handling game commands.
//!
//! It implements the [`Subscriber`] trait for [`GameEvent`] and listens specifically
//! for [`CommandRequest`](crate::unchained::events::models::CommandRequest) events.
//!
//! # Architecture
//!
//! - [`CommandSubscriber`]: Manages a collection of registered commands and dispatches requests to them.
//! - [`ErasedCommand`]: The type-erased trait used to store different commands in a single collection.
//!
//! # Integration
//!
//! The `CommandSubscriber` is a key component of the event system, typically initialized
//! in `src/features/events.rs`. It bridges the gap between the low-level event bus and
//! the high-level [`Command`](crate::unchained::commands::Command) trait definitions.
//!
//! For more details on how to define commands, see the documentation in [`src/commands.rs`](crate::unchained::commands).
//!
//! # Execution Flow
//!
//! 1. A `CommandRequest` is published to the `game_event_bus`.
//! 2. The `CommandSubscriber` receives the event via `on_event`.
//! 3. It identifies the target command by name.
//! 4. It verifies permissions and execution source.
//! 5. It executes the command and publishes results to the [`BroadcastMessage`] bus.
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::events::models::{
    CommandExecuted, CommandRejected, CommandRequest, CommandSource, GameEvent,
};
use async_trait::async_trait;
use clap::{CommandFactory, Parser};
use std::collections::HashMap;
// use crate::unchained::features::events::EVENT_SYSTEM;

// use std::marker::PhantomData;
use crate::unchained::commands::{Command, CommandHandler, ErasedCommand};
use crate::unchained::features::discord::{outbound::DiscordOutbox, SharedDiscordConfig};

pub struct CommandSubscriber {
    commands: HashMap<String, Box<dyn ErasedCommand>>,
    broadcaster: &'static EventPublisher<BroadcastMessage>,
    game_event_publisher: &'static EventPublisher<GameEvent>,
    discord_config: Option<SharedDiscordConfig>,
    discord_outbox: Option<DiscordOutbox>,
}

enum CommandOutcome {
    Executed,
    Rejected(CommandRejected),
}

impl CommandSubscriber {
    pub fn new(
        broadcaster: &'static EventPublisher<BroadcastMessage>,
        game_event_publisher: &'static EventPublisher<GameEvent>,
    ) -> Self {
        Self {
            commands: HashMap::new(),
            broadcaster,
            game_event_publisher,
            discord_config: None,
            discord_outbox: None,
        }
    }

    pub fn set_discord_connection(&mut self, config: SharedDiscordConfig, outbox: DiscordOutbox) {
        self.discord_config = Some(config);
        self.discord_outbox = Some(outbox);
    }

    pub fn get_registered_commands(&self) -> Vec<&dyn ErasedCommand> {
        self.commands.values().map(|c| c.as_ref()).collect()
    }

    pub fn register<T, Args>(&mut self, command: T)
    where
        T: Command<Args> + 'static,
        Args: Parser + CommandFactory + Send + Sync + 'static,
    {
        let cmd_handler = CommandHandler::new(command);
        let name = cmd_handler.name().to_lowercase();
        self.commands.insert(name, Box::new(cmd_handler));
    }

    async fn send_help(&self, source: CommandSource, show_all: bool) {
        let show_emojis = source == CommandSource::Discord;

        let title = if show_emojis {
            "🛠️ Sleuth System Help"
        } else {
            "Sleuth System Help"
        };
        let content = if show_all {
            "All available commands:".to_string()
        } else {
            format!("Available commands for {}:", source)
        };

        let mut commands_by_group: HashMap<String, Vec<&dyn ErasedCommand>> = HashMap::new();
        let mut seen_sources = std::collections::BTreeSet::new();

        for command in self.commands.values() {
            let sources = command.sources();
            if !show_all && !sources.accepts(&source) {
                continue;
            }

            commands_by_group
                .entry(command.group())
                .or_default()
                .push(command.as_ref());

            seen_sources.insert(sources);
        }

        let mut sorted_groups: Vec<String> = commands_by_group.keys().cloned().collect();
        sorted_groups.sort();

        let mut fields = Vec::new();
        let mut full_text_game = String::new();

        for group_name in sorted_groups {
            let mut commands = commands_by_group.remove(&group_name).unwrap();
            commands.sort_by_key(|c| c.name());

            let group_text = commands
                .iter()
                .map(|c| c.help(show_emojis, show_all))
                .collect::<Vec<_>>()
                .join("\n");

            fields.push((group_name.clone(), group_text.clone()));

            if !full_text_game.is_empty() {
                full_text_game.push_str("\n\n");
            }
            full_text_game.push_str(&format!("--- {} ---\n{}", group_name, group_text));
        }

        let mut footer = String::new();
        let mut footer_parts = Vec::new();

        if show_all {
            footer_parts.extend(seen_sources.into_iter().map(|sources| sources.legend(show_emojis)));
            footer_parts.push(if show_emojis { "🔒-Admin only" } else { "[Admin]-Admin only" }.to_owned());
        }

        footer.push_str(&footer_parts.join(" | "));

        if fields.is_empty() {
            return;
        }

        match source {
            CommandSource::Discord => {
                if let (Some(config), Some(outbox)) = (&self.discord_config, &self.discord_outbox) {
                    let mut embed = serenity::all::CreateEmbed::new()
                        .title(title)
                        .description(content)
                        .footer(serenity::all::CreateEmbedFooter::new(footer))
                        .color(0x3498db);

                    for (name, text) in fields {
                        embed = embed.field(name, text, false);
                    }

                    let help_msg = serenity::all::CreateMessage::new().embed(embed);

                    let channel_id = config.general_chat_channel_id;
                    outbox.send(channel_id, help_msg);
                }
            }
            CommandSource::GameChat => {
                let full_msg = format!("{}: {}\n{}\n{}", title, content, full_text_game, footer);
                #[cfg(not(test))]
                crate::unchained::features::native_chat::send_ingame_message(full_msg, None);
                #[cfg(test)]
                self.broadcaster.publish(full_msg.into());
            }
            CommandSource::ServerConsole | CommandSource::ClientConsole => {
                sinfo!("{}: {}\n{}\n{}", title, content, full_text_game, footer);
            }
        }
    }

    async fn handle_command(
        &self,
        command: &dyn ErasedCommand,
        req: &CommandRequest,
    ) -> CommandOutcome {
        let executed_from_console = matches!(req.source, CommandSource::ServerConsole | CommandSource::ClientConsole);
        if !authorized_dispatch(command.declaration(), req) {
            return CommandOutcome::Rejected(CommandRejected {
                name: req.name.clone(),
                args: req.args.clone(),
                raw_args: req.raw_args.clone(),
                actor: req.actor.clone(),
                source: req.source.clone(),
                rejection_reason: "Command requires server authorization".to_owned(),
            });
        }

        let sources = command.sources();
        if !sources.accepts(&req.source) {
            let allowed = sources.allowed().map(|source| source.to_string()).collect::<Vec<_>>().join(" or ");
            let rejection_reason = format!("Command '{}' must be executed from {}, but request source was {}", req.name, allowed, req.source);
            if !executed_from_console {
                self.broadcaster.publish(format!("Error: {rejection_reason}").into());
            }
            return CommandOutcome::Rejected(CommandRejected {
                name: req.name.clone(), args: req.args.clone(), raw_args: req.raw_args.clone(),
                actor: req.actor.clone(), source: req.source.clone(), rejection_reason,
            });
        }

        let required = match req.actor.identity {
            // authorized_dispatch verified the native role verdict for this exact handler.
            crate::unchained::events::models::ActorIdentity::AuthorizedRpcPlayer { .. } => command.handler_permissions(),
            _ => command.required_permissions(),
        };
        if !req.actor.permissions.flags.contains(required) {
            let rejection_reason = format!(
                "User '{}' is missing required permissions to execute '{}'",
                req.actor.display_name, req.name
            );

            if !executed_from_console {
                self.broadcaster.publish(
                    format!(
                        "Error: User '{}' is not allowed to execute command '{}'.",
                        req.actor.display_name, req.name
                    )
                    .into(),
                );
            }
            return CommandOutcome::Rejected(CommandRejected {
                name: req.name.clone(),
                args: req.args.clone(),
                raw_args: req.raw_args.clone(),
                actor: req.actor.clone(),
                source: req.source.clone(),
                rejection_reason,
            });
        }

        if !executed_from_console {
            sinfo!(
                "User '{}' executed command '{} {}'",
                req.actor.display_name,
                req.name,
                req.raw_args
            );
        }

        command.execute(req).await;
        CommandOutcome::Executed
    }
}

#[async_trait]
impl Subscriber<GameEvent> for CommandSubscriber {
    fn identifier(&self) -> &'static str {
        "CommandSubscriber"
    }

    async fn on_event(&mut self, event: &GameEvent) {
        for command in self.commands.values() {
            command.on_event(event).await;
        }

        if let GameEvent::CommandRequestEvent(req) = event {
            let cmd_name = req.name.to_lowercase();

            if cmd_name == "help" {
                let show_all = req.args.iter().any(|arg| arg == "--all");
                self.send_help(req.source.clone(), show_all).await;
                return;
            }

            let maybe_command = self.commands.get(&cmd_name);

            if maybe_command.is_none() {
                let rejection_reason = format!("Command '{}' does not exist", req.name);
                self.broadcaster.publish(
                    format!(
                        "User '{}' attempted to execute non-existent command '{}'.",
                        req.actor.display_name, req.name
                    )
                    .into(),
                );
                let rejected = CommandRejected {
                    name: req.name.clone(),
                    args: req.args.clone(),
                    raw_args: req.raw_args.clone(),
                    actor: req.actor.clone(),
                    source: req.source.clone(),
                    rejection_reason,
                };
                self.game_event_publisher
                    .publish(GameEvent::CommandRejectedEvent(rejected));
                return;
            }

            match self
                .handle_command(maybe_command.unwrap().as_ref(), req)
                .await
            {
                CommandOutcome::Executed => {
                    let cmd = CommandExecuted {
                        name: req.name.clone(),
                        args: req.args.clone(),
                        raw_args: req.raw_args.clone(),
                        actor: req.actor.clone(),
                        source: req.source.clone(),
                    };
                    self.game_event_publisher
                        .publish(GameEvent::CommandExecutedEvent(cmd));
                }
                CommandOutcome::Rejected(rejected) => {
                    self.game_event_publisher
                        .publish(GameEvent::CommandRejectedEvent(rejected));
                }
            }
        }
    }

    async fn on_tick(&mut self) {
        for command in self.commands.values() {
            command.on_tick().await;
        }
    }
}

fn authorized_dispatch(declaration: Option<&crate::unchained::commands::CommandDeclaration>, req: &CommandRequest) -> bool {
    use crate::unchained::{commands::RpcRole, events::models::ActorIdentity};
    let rpc = declaration.filter(|d| d.rpc.is_some());
    if let ActorIdentity::AuthorizedRpcPlayer { command_type, .. } = &req.actor.identity {
        return rpc.is_some_and(|d| (d.args)() == *command_type);
    }
    let Some(d) = rpc else { return true };
    match (&req.source, &req.actor.identity) {
        (CommandSource::ServerConsole, ActorIdentity::ServerConsole) => req.actor.permissions.flags.is_all(),
        // Discord supplies its own authenticated actor. Only roles mapped by the
        // Discord integration can be checked without a native player controller.
        (CommandSource::Discord, ActorIdentity::DiscordUser { .. }) => {
            matches!(d.rpc, Some(RpcRole::Required("admin" | "moderator")))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::events::models::PermissionFlags;
    use crate::unchained::test_utils::{
        mock_actor, mock_actor_elevated, mock_broadcaster, mock_command_request,
        mock_game_event_publisher, TestArgs, TestCommand,
    };
    use std::sync::Arc;

    #[tokio::test]
    async fn test_command_subscriber_unknown_command() {
        let (broadcaster, _messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);
        subscriber.register::<TestCommand, TestArgs>(TestCommand);

        let actor = mock_actor("TestUser");
        let req = mock_command_request(actor, "unknown", vec!["what".to_string()]);
        let event = GameEvent::CommandRequestEvent(req);

        // This should not panic and should not execute TestCommand
        subscriber.on_event(&event).await;
    }

    #[tokio::test]
    async fn test_command_handler_parsing_failure() {
        let cmd = TestCommand;
        let handler = CommandHandler::<TestCommand, TestArgs>::new(cmd);

        let actor = mock_actor("TestUser");
        let req = mock_command_request(actor, "test", vec!["hello".to_string()]);

        // This should print "Failed to parse command arguments" but not panic
        handler.execute(&req).await;
    }

    #[unchained_plugin_proc_macros::game_command(input = [chat, console], name = "setbool", about = "sets a bool when executed")]
    #[derive(Parser, Debug)]
    struct SetBoolArgs {}

    struct SetBoolCommand {
        pub executed: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait]
    impl Command<SetBoolArgs> for SetBoolCommand {
        fn required_permissions(&self) -> PermissionFlags {
            PermissionFlags::START_VOTE
        }

        async fn execute(&self, _args: SetBoolArgs, _command: &CommandRequest) {
            self.executed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn game_info_derives_admin_and_host_console_requirements() {
        use crate::unchained::modules::game_info::GameInfoCommand;
        let handler = CommandHandler::new(GameInfoCommand);
        assert!(handler.required_permissions().contains(PermissionFlags::ADMIN));
        assert!(handler.sources().accepts(&CommandSource::ServerConsole));
        assert!(!handler.sources().accepts(&CommandSource::ClientConsole));
        assert!(!handler.sources().accepts(&CommandSource::GameChat));
        assert!(!handler.sources().accepts(&CommandSource::Discord));
    }

    #[tokio::test]
    async fn remote_console_executes_only_the_server_authorized_handler() {
        use crate::unchained::events::models::ActorIdentity;
        use std::{any::TypeId, sync::atomic::{AtomicBool, Ordering}};

        #[unchained_plugin_proc_macros::game_command(input = [console], role = "admin", name = "rpc-test")]
        #[derive(Parser)]
        struct RpcArgs {
            message: String,
        }
        struct RpcTest(Arc<AtomicBool>);
        #[async_trait]
        impl Command<RpcArgs> for RpcTest {
            async fn execute(&self, args: RpcArgs, _: &CommandRequest) {
                assert_eq!(args.message, "two words");
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let executed = Arc::new(AtomicBool::new(false));
        let handler = CommandHandler::new(RpcTest(executed.clone()));
        let (broadcaster, _) = mock_broadcaster();
        let (publisher, _) = mock_game_event_publisher();
        let subscriber = CommandSubscriber::new(broadcaster, publisher);
        let mut req = mock_command_request(mock_actor("Player"), "rpc-test", vec!["two words".into()]);
        req.source = CommandSource::ClientConsole;
        assert!(matches!(subscriber.handle_command(&handler, &req).await, CommandOutcome::Rejected(_)));
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id: 10, verified_account: None, command_type: TypeId::of::<TestArgs>() };
        assert!(matches!(subscriber.handle_command(&handler, &req).await, CommandOutcome::Rejected(_)));
        assert!(!executed.load(Ordering::SeqCst));
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id: 10, verified_account: None, command_type: TypeId::of::<RpcArgs>() };
        req.actor.permissions.flags = PermissionFlags::USER;
        assert!(matches!(subscriber.handle_command(&handler, &req).await, CommandOutcome::Executed));
        assert!(executed.load(Ordering::SeqCst));
    }

    #[test]
    fn both_inputs_expose_one_handler_to_console_and_chat() {
        let handler = CommandHandler::new(SetBoolCommand { executed: Arc::default() });
        assert_eq!(handler.name(), "setbool");
        assert!(handler.sources().accepts(&CommandSource::ServerConsole));
        assert!(handler.sources().accepts(&CommandSource::GameChat));
        assert!(!handler.sources().accepts(&CommandSource::Discord));
        assert!(handler.declaration().unwrap().rpc.is_none());
    }

    #[tokio::test]
    async fn shared_subscriber_dispatches_registered_command() {
        let (broadcaster, _messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);
        let setbool_executed = Arc::new(std::sync::atomic::AtomicBool::new(false));

        subscriber.register::<TestCommand, TestArgs>(TestCommand);
        subscriber.register::<SetBoolCommand, SetBoolArgs>(SetBoolCommand {
            executed: setbool_executed.clone(),
        });
        let mut subscriber: Box<dyn Subscriber<GameEvent>> =
            Box::new(Arc::new(tokio::sync::Mutex::new(subscriber)));

        let actor = mock_actor("TestUser");
        let req = mock_command_request(actor, "setbool", vec![]);
        let event = GameEvent::CommandRequestEvent(req);
        subscriber.on_event(&event).await;

        assert!(setbool_executed.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn shared_subscriber_forwards_ticks() {
        #[derive(Parser, Debug)]
        #[command(name = "tick")]
        struct TickArgs {}

        struct TickCommand {
            ticked: Arc<std::sync::atomic::AtomicBool>,
        }
        #[async_trait]
        impl Command<TickArgs> for TickCommand {
            fn required_permissions(&self) -> PermissionFlags {
                PermissionFlags::USER
            }

            async fn execute(&self, _args: TickArgs, _command: &CommandRequest) {}
            async fn on_tick(&self) {
                self.ticked.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let ticked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (broadcaster, _messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);
        subscriber.register::<TickCommand, TickArgs>(TickCommand {
            ticked: ticked.clone(),
        });
        let mut subscriber: Box<dyn Subscriber<GameEvent>> =
            Box::new(Arc::new(tokio::sync::Mutex::new(subscriber)));

        subscriber.on_tick().await;
        assert!(ticked.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn test_command_permission_denied() {
        #[derive(Parser, Debug)]
        #[command(name = "admin_only")]
        struct AdminOnlyArgs {}

        struct AdminOnlyCommand {
            executed: Arc<std::sync::atomic::AtomicBool>,
        }

        #[async_trait]
        impl Command<AdminOnlyArgs> for AdminOnlyCommand {
            fn required_permissions(&self) -> PermissionFlags {
                PermissionFlags::ADMIN
            }
            async fn execute(&self, _args: AdminOnlyArgs, _command: &CommandRequest) {
                self.executed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let executed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (broadcaster, _messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);
        subscriber.register::<AdminOnlyCommand, AdminOnlyArgs>(AdminOnlyCommand {
            executed: executed.clone(),
        });

        let actor = mock_actor_elevated("NormalUser", false);
        let req = mock_command_request(actor, "admin_only", vec![]);
        let event = GameEvent::CommandRequestEvent(req);
        subscriber.on_event(&event).await;

        assert!(
            !executed.load(std::sync::atomic::Ordering::SeqCst),
            "Command should not execute for user without ADMIN permission"
        );
    }

    #[tokio::test]
    async fn test_command_permission_allowed() {
        #[derive(Parser, Debug)]
        #[command(name = "user_command")]
        struct UserCommandArgs {}

        struct UserCommand {
            executed: Arc<std::sync::atomic::AtomicBool>,
        }

        #[async_trait]
        impl Command<UserCommandArgs> for UserCommand {
            fn required_permissions(&self) -> PermissionFlags {
                PermissionFlags::USER
            }
            async fn execute(&self, _args: UserCommandArgs, _command: &CommandRequest) {
                self.executed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let executed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (broadcaster, _messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);
        subscriber.register::<UserCommand, UserCommandArgs>(UserCommand {
            executed: executed.clone(),
        });

        let actor = mock_actor_elevated("AdminUser", true);
        let req = mock_command_request(actor, "user_command", vec![]);
        let event = GameEvent::CommandRequestEvent(req);
        subscriber.on_event(&event).await;

        assert!(
            executed.load(std::sync::atomic::Ordering::SeqCst),
            "Admin should be allowed to execute USER command"
        );
    }

    #[test_case::test_case(CommandSource::GameChat; "game_chat")]
    #[test_case::test_case(CommandSource::Discord; "discord")]
    #[tokio::test]
    async fn console_only_command_rejects_remote_sources_even_for_admins(source: CommandSource) {
        use crate::unchained::modules::mod_list::{ListModsArgs, ListModsCommand};
        let (broadcaster, _) = mock_broadcaster();
        let (publisher, _) = mock_game_event_publisher();
        let subscriber = CommandSubscriber::new(broadcaster, publisher);
        let command = CommandHandler::<ListModsCommand, ListModsArgs>::new(ListModsCommand);
        let mut request = mock_command_request(mock_actor_elevated("Console", true), "mod-list", vec![]);
        request.source = source;
        let CommandOutcome::Rejected(rejection) = subscriber.handle_command(&command, &request).await
            else { panic!("remote source executed a console-only command"); };
        assert!(rejection.rejection_reason.contains("must be executed from ServerConsole"));
    }

    #[tokio::test]
    async fn test_help_from_game_chat() {
        let (broadcaster, messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);

        subscriber.register::<TestCommand, TestArgs>(TestCommand);

        #[derive(Parser, Debug)]
        #[command(name = "discord_only", about = "Discord only command")]
        struct DiscordOnlyArgs {}
        struct DiscordOnlyCommand;
        #[async_trait]
        impl Command<DiscordOnlyArgs> for DiscordOnlyCommand {
            fn required_permissions(&self) -> PermissionFlags {
                PermissionFlags::empty()
            }
            fn required_source(&self) -> Option<crate::unchained::events::models::CommandSource> {
                Some(crate::unchained::events::models::CommandSource::Discord)
            }
            async fn execute(&self, _args: DiscordOnlyArgs, _command: &CommandRequest) {}
        }
        subscriber.register::<DiscordOnlyCommand, DiscordOnlyArgs>(DiscordOnlyCommand);

        let actor = mock_actor("TestUser");
        let mut req = mock_command_request(actor, "help", vec![]);
        req.source = crate::unchained::events::models::CommandSource::GameChat;

        let event = GameEvent::CommandRequestEvent(req);
        subscriber.on_event(&event).await;

        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        {
            let msgs = messages.lock().await;
            let help_text = format!("{:?}", msgs.last().unwrap());
            assert!(help_text.contains("`!test <message> <flag>`"));
            assert!(!help_text.contains("`!discord_only`"));
            assert!(!help_text.contains("[Game]-Game Only"));
            assert!(!help_text.contains("[Global]-Executable from anywhere"));
            assert!(!help_text.contains("🎮"));
            assert!(!help_text.contains("🌐"));
        }
    }

    #[tokio::test]
    async fn test_help_from_discord() {
        let (broadcaster, messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);

        subscriber.register::<TestCommand, TestArgs>(TestCommand);

        let actor = mock_actor("TestUser");
        let mut req_discord = mock_command_request(actor, "help", vec![]);
        req_discord.source = crate::unchained::events::models::CommandSource::Discord;
        subscriber
            .on_event(&GameEvent::CommandRequestEvent(req_discord))
            .await;

        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        {
            let msgs = messages.lock().await;
            // No message sent to broadcaster since source was Discord and no discord connection set
            assert_eq!(msgs.len(), 0);
        }
    }

    #[tokio::test]
    async fn test_help_all_from_game_chat() {
        let (broadcaster, messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);

        subscriber.register::<TestCommand, TestArgs>(TestCommand);

        #[derive(Parser, Debug)]
        #[command(name = "discord_only", about = "Discord only command")]
        struct DiscordOnlyArgs {}
        struct DiscordOnlyCommand;
        #[async_trait]
        impl Command<DiscordOnlyArgs> for DiscordOnlyCommand {
            fn required_permissions(&self) -> PermissionFlags {
                PermissionFlags::empty()
            }
            fn required_source(&self) -> Option<crate::unchained::events::models::CommandSource> {
                Some(crate::unchained::events::models::CommandSource::Discord)
            }
            async fn execute(&self, _args: DiscordOnlyArgs, _command: &CommandRequest) {}
        }
        subscriber.register::<DiscordOnlyCommand, DiscordOnlyArgs>(DiscordOnlyCommand);

        let actor = mock_actor("TestUser");
        let mut req_all = mock_command_request(actor, "help", vec!["--all".to_string()]);
        req_all.source = crate::unchained::events::models::CommandSource::GameChat;
        subscriber
            .on_event(&GameEvent::CommandRequestEvent(req_all))
            .await;

        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        {
            let msgs = messages.lock().await;
            let help_text = format!("{:?}", msgs.last().unwrap());
            assert!(help_text.contains("`!test <message> <flag>`"));
            assert!(help_text.contains("`!discord_only`"));
            assert!(help_text.contains("[Discord]-Discord Only"));
            assert!(help_text.contains("[Global]-Executable from anywhere"));
        }
    }
}
