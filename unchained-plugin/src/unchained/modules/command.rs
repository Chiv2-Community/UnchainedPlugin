//! Dispatch [commands](crate::unchained::commands) and publish their outcomes on the game event bus.
use crate::unchained::commands::{Command, CommandHandler, ErasedCommand};
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::events::models::{
    ActorIdentity, CommandRejected, CommandRequest, CommandSource, GameEvent,
};
use async_trait::async_trait;
use clap::Parser;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use crate::unchained::features::discord::{outbound::DiscordOutbox, SharedDiscordConfig};

pub struct CommandSubscriber {
    commands: HashMap<String, Box<dyn ErasedCommand>>,
    broadcaster: EventPublisher<BroadcastMessage>,
    game_event_publisher: EventPublisher<GameEvent>,
    discord: Option<(SharedDiscordConfig, DiscordOutbox)>,
}

impl CommandSubscriber {
    pub fn new(
        broadcaster: &EventPublisher<BroadcastMessage>,
        game_event_publisher: &EventPublisher<GameEvent>,
    ) -> Self {
        Self {
            commands: HashMap::new(),
            broadcaster: broadcaster.clone(),
            game_event_publisher: game_event_publisher.clone(),
            discord: None,
        }
    }

    pub fn set_discord_connection(&mut self, config: SharedDiscordConfig, outbox: DiscordOutbox) {
        self.discord = Some((config, outbox));
    }

    pub fn get_registered_commands(&self) -> Vec<&dyn ErasedCommand> {
        self.commands.values().map(|c| c.as_ref()).collect()
    }

    pub(crate) fn accepts(&self, name: &str, source: &CommandSource) -> bool {
        self.commands.get(name).is_some_and(|command| command.sources().accepts(source))
    }

    pub fn register<T, Args>(&mut self, command: T)
    where
        T: Command<Args> + 'static,
        Args: Parser + Send + Sync + 'static,
    {
        let cmd_handler = CommandHandler::new(command);
        let name = cmd_handler.name().to_lowercase();
        self.commands.insert(name, Box::new(cmd_handler));
    }

    fn send_help(&self, source: CommandSource, show_all: bool) {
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

        let mut commands_by_group: BTreeMap<String, Vec<&dyn ErasedCommand>> = BTreeMap::new();
        let mut seen_sources = BTreeSet::new();

        for command in self.commands.values() {
            let sources = command.sources();
            if !show_all && !sources.accepts(&source) {
                continue;
            }

            commands_by_group
                .entry(command.group())
                .or_default()
                .push(command.as_ref());

            if show_all {
                seen_sources.insert(sources);
            }
        }

        let mut fields = Vec::new();
        for (group_name, mut commands) in commands_by_group {
            commands.sort_by_key(|c| c.name());

            let group_text = commands
                .iter()
                .map(|c| c.help(show_emojis, show_all))
                .collect::<Vec<_>>()
                .join("\n");

            fields.push((group_name, group_text));
        }

        if fields.is_empty() {
            return;
        }
        let mut footer_parts: Vec<_> = seen_sources.into_iter().map(|sources| sources.legend(show_emojis)).collect();
        if show_all {
            footer_parts.push(if show_emojis { "🔒-Admin only" } else { "[Admin]-Admin only" }.to_owned());
        }
        let footer = footer_parts.join(" | ");

        match source {
            CommandSource::Discord => {
                if let Some((config, outbox)) = &self.discord {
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
            CommandSource::GameChat | CommandSource::ServerConsole | CommandSource::ClientConsole => {
                let body = fields.into_iter()
                    .map(|(group, text)| format!("--- {group} ---\n{text}"))
                    .collect::<Vec<_>>().join("\n\n");
                let full_msg = format!("{title}: {content}\n{body}\n{footer}");
                if source != CommandSource::GameChat {
                    sinfo!("{full_msg}");
                    return;
                }
                #[cfg(not(test))]
                crate::unchained::features::native_chat::send_ingame_message(full_msg, None);
                #[cfg(test)]
                self.broadcaster.publish(full_msg.into());
            }
        }
    }

    async fn handle_command(
        &self,
        command: &dyn ErasedCommand,
        req: &CommandRequest,
    ) -> Result<(), String> {
        let executed_from_console = matches!(req.source, CommandSource::ServerConsole | CommandSource::ClientConsole);
        if !authorized_dispatch(command.declaration(), req) {
            return Err("Command requires server authorization".into());
        }

        let sources = command.sources();
        if !sources.accepts(&req.source) {
            let allowed = sources.allowed().map(|source| source.to_string()).collect::<Vec<_>>().join(" or ");
            let rejection_reason = format!("Command '{}' must be executed from {}, but request source was {}", req.name, allowed, req.source);
            if !executed_from_console {
                self.broadcaster.publish(format!("Error: {rejection_reason}").into());
            }
            return Err(rejection_reason);
        }

        let required = match req.actor.identity {
            // authorized_dispatch verified the native role verdict for this exact handler.
            ActorIdentity::AuthorizedRpcPlayer { .. } => command.handler_permissions(),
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
            return Err(rejection_reason);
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
        Ok(())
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

        let GameEvent::CommandRequestEvent(req) = event else { return };
        let name = req.name.to_lowercase();
        if name == "help" {
            self.send_help(req.source.clone(), req.args.iter().any(|arg| arg == "--all"));
            return;
        }

        let result = if let Some(command) = self.commands.get(&name) {
            self.handle_command(command.as_ref(), req).await
        } else {
            self.broadcaster.publish(format!(
                "User '{}' attempted to execute non-existent command '{}'.",
                req.actor.display_name, req.name
            ).into());
            Err(format!("Command '{}' does not exist", req.name))
        };
        self.game_event_publisher.publish(match result {
            Ok(()) => GameEvent::CommandExecutedEvent(req.clone()),
            Err(rejection_reason) => GameEvent::CommandRejectedEvent(CommandRejected {
                request: req.clone(),
                rejection_reason,
            }),
        });
    }

    async fn on_tick(&mut self) {
        for command in self.commands.values() {
            command.on_tick().await;
        }
    }
}

fn authorized_dispatch(declaration: Option<&crate::unchained::commands::CommandDeclaration>, req: &CommandRequest) -> bool {
    use crate::unchained::commands::RpcRole;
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
        mock_actor, mock_actor_elevated, mock_command_request, TestArgs, TestCommand,
    };
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    fn subscriber() -> (CommandSubscriber, UnboundedReceiver<BroadcastMessage>, UnboundedReceiver<GameEvent>) {
        let (broadcast, messages) = unbounded_channel();
        let (publisher, events) = unbounded_channel();
        let subscriber = CommandSubscriber::new(&EventPublisher::new(broadcast), &EventPublisher::new(publisher));
        (subscriber, messages, events)
    }

    #[tokio::test]
    async fn test_command_subscriber_unknown_command() {
        let (mut subscriber, _, mut events) = subscriber();
        let req = mock_command_request(mock_actor("TestUser"), "unknown", vec!["what".into()]);
        subscriber.on_event(&GameEvent::CommandRequestEvent(req)).await;
        let GameEvent::CommandRejectedEvent(rejected) = events.try_recv().unwrap() else {
            panic!("expected command rejection");
        };
        assert_eq!(rejected.request.name, "unknown");
        assert_eq!(rejected.request.raw_args, "what");
        assert!(rejected.rejection_reason.contains("does not exist"));
        assert!(events.try_recv().is_err());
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

    #[unchained_plugin_proc_macros::game_command(input(chat, console), name = "setbool", about = "sets a bool when executed")]
    #[derive(Parser, Debug)]
    struct SetBoolArgs {}

    struct SetBoolCommand {
        executed: Arc<AtomicBool>,
        required: PermissionFlags,
    }

    #[async_trait]
    impl Command<SetBoolArgs> for SetBoolCommand {
        fn required_permissions(&self) -> PermissionFlags {
            self.required.clone()
        }

        async fn execute(&self, _args: SetBoolArgs, _command: &CommandRequest) {
            self.executed.store(true, Ordering::SeqCst);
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
        use std::any::TypeId;

        #[unchained_plugin_proc_macros::game_command(input(console), role = "admin", name = "rpc-test")]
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
        let (subscriber, _, _) = subscriber();
        let mut req = mock_command_request(mock_actor("Player"), "rpc-test", vec!["two words".into()]);
        req.source = CommandSource::ClientConsole;
        assert!(subscriber.handle_command(&handler, &req).await.is_err());
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id: 10, command_type: TypeId::of::<TestArgs>() };
        assert!(subscriber.handle_command(&handler, &req).await.is_err());
        assert!(!executed.load(Ordering::SeqCst));
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id: 10, command_type: TypeId::of::<RpcArgs>() };
        req.actor.permissions.flags = PermissionFlags::USER;
        subscriber.handle_command(&handler, &req).await.unwrap();
        assert!(executed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn shared_subscriber_dispatches_registered_command() {
        let (mut subscriber, _, mut events) = subscriber();
        let setbool_executed = Arc::new(AtomicBool::new(false));
        subscriber.register(SetBoolCommand {
            executed: setbool_executed.clone(),
            required: PermissionFlags::START_VOTE,
        });
        assert!(subscriber.accepts("setbool", &CommandSource::ServerConsole));
        assert!(subscriber.accepts("setbool", &CommandSource::ClientConsole));
        assert!(subscriber.accepts("setbool", &CommandSource::GameChat));
        assert!(!subscriber.accepts("setbool", &CommandSource::Discord));
        assert!(!subscriber.accepts("unknown", &CommandSource::ServerConsole));
        let mut subscriber: Box<dyn Subscriber<GameEvent>> =
            Box::new(Arc::new(tokio::sync::Mutex::new(subscriber)));

        let actor = mock_actor("TestUser");
        let req = mock_command_request(actor, "setbool", vec![]);
        let event = GameEvent::CommandRequestEvent(req);
        subscriber.on_event(&event).await;

        assert!(setbool_executed.load(Ordering::SeqCst));
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandExecutedEvent(cmd)) if cmd.name == "setbool"));
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn shared_subscriber_forwards_ticks() {
        #[derive(Parser, Debug)]
        #[command(name = "tick")]
        struct TickArgs {}

        struct TickCommand {
            ticked: Arc<AtomicBool>,
        }
        #[async_trait]
        impl Command<TickArgs> for TickCommand {
            async fn execute(&self, _args: TickArgs, _command: &CommandRequest) {}
            async fn on_tick(&self) {
                self.ticked.store(true, Ordering::SeqCst);
            }
        }

        let ticked = Arc::new(AtomicBool::new(false));
        let (mut subscriber, _, _) = subscriber();
        subscriber.register(TickCommand { ticked: ticked.clone() });
        let mut subscriber: Box<dyn Subscriber<GameEvent>> =
            Box::new(Arc::new(tokio::sync::Mutex::new(subscriber)));

        subscriber.on_tick().await;
        assert!(ticked.load(Ordering::SeqCst));
    }

    #[test_case::test_case(false, PermissionFlags::ADMIN, false; "user denied admin command")]
    #[test_case::test_case(true, PermissionFlags::USER, true; "admin allowed user command")]
    #[tokio::test]
    async fn command_permissions(elevated: bool, required: PermissionFlags, allowed: bool) {
        let (mut subscriber, _, _) = subscriber();
        let executed = Arc::new(AtomicBool::new(false));
        subscriber.register(SetBoolCommand { executed: executed.clone(), required });
        let req = mock_command_request(mock_actor_elevated("User", elevated), "setbool", vec![]);
        subscriber.on_event(&GameEvent::CommandRequestEvent(req)).await;
        assert_eq!(executed.load(Ordering::SeqCst), allowed);
    }

    #[test_case::test_case(CommandSource::GameChat; "game_chat")]
    #[test_case::test_case(CommandSource::Discord; "discord")]
    #[tokio::test]
    async fn console_only_command_rejects_remote_sources_even_for_admins(source: CommandSource) {
        use crate::unchained::modules::mod_list::{ListModsArgs, ListModsCommand};
        let (subscriber, _, _) = subscriber();
        let command = CommandHandler::<ListModsCommand, ListModsArgs>::new(ListModsCommand);
        let mut request = mock_command_request(mock_actor_elevated("Console", true), "mod-list", vec![]);
        request.source = source;
        let reason = subscriber.handle_command(&command, &request).await.unwrap_err();
        assert!(reason.contains("must be executed from ServerConsole"));
    }

    #[test_case::test_case(CommandSource::GameChat, false; "game chat")]
    #[test_case::test_case(CommandSource::GameChat, true; "game chat all")]
    #[test_case::test_case(CommandSource::Discord, false; "discord does not broadcast")]
    #[tokio::test]
    async fn help_filters_commands_and_routes_output(source: CommandSource, show_all: bool) {
        #[derive(Parser, Debug)]
        #[command(name = "discord_only", about = "Discord only command")]
        struct DiscordOnlyArgs {}
        struct DiscordOnlyCommand;
        #[async_trait]
        impl Command<DiscordOnlyArgs> for DiscordOnlyCommand {
            fn required_source(&self) -> Option<CommandSource> {
                Some(CommandSource::Discord)
            }
            async fn execute(&self, _args: DiscordOnlyArgs, _command: &CommandRequest) {}
        }
        let (mut subscriber, mut messages, _) = subscriber();
        subscriber.register(TestCommand);
        subscriber.register(DiscordOnlyCommand);

        let args = if show_all { vec!["--all".into()] } else { vec![] };
        let mut req = mock_command_request(mock_actor("TestUser"), "help", args);
        req.source = source.clone();
        subscriber.on_event(&GameEvent::CommandRequestEvent(req)).await;
        if source == CommandSource::Discord {
            assert!(messages.try_recv().is_err());
            return;
        }
        let text = messages.try_recv().unwrap().to_plain_text();
        assert!(text.contains("`!test <message> <flag>`"));
        assert_eq!(text.contains("`!discord_only`"), show_all);
        assert_eq!(text.contains("[Discord]-Discord Only"), show_all);
        assert_eq!(text.contains("[Global]-Executable from anywhere"), show_all);
        assert!(!text.contains("🎮") && !text.contains("🌐"));
    }
}
