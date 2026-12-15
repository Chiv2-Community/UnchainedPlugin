//! Dispatch [commands](crate::unchained::commands) and publish their outcomes on the game event bus.
use crate::unchained::commands::{Command, CommandArgs, CommandDeclaration, CommandError, CommandHandler, ErasedCommand, RpcRole};
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::events::models::{
    ActorIdentity, CommandFailed, CommandRejected, CommandRequest, CommandSource, GameEvent,
};
use async_trait::async_trait;
use std::sync::{Arc, OnceLock, RwLock};
use std::collections::{BTreeMap, BTreeSet};
use crate::unchained::features::discord::{outbound::DiscordOutbox, SharedDiscordConfig};

type Handlers = BTreeMap<String, Arc<dyn ErasedCommand>>;

#[derive(Clone)]
pub struct CommandSubscriber {
    // Native hooks look up commands synchronously. Never hold this lock across an await.
    commands: Arc<RwLock<Handlers>>,
    broadcaster: EventPublisher<BroadcastMessage>,
    game_event_publisher: EventPublisher<GameEvent>,
    discord: Arc<OnceLock<(SharedDiscordConfig, DiscordOutbox)>>,
}

impl CommandSubscriber {
    pub fn new(
        broadcaster: &EventPublisher<BroadcastMessage>,
        game_event_publisher: &EventPublisher<GameEvent>,
    ) -> Self {
        Self {
            commands: Arc::default(),
            broadcaster: broadcaster.clone(),
            game_event_publisher: game_event_publisher.clone(),
            discord: Arc::default(),
        }
    }

    pub fn set_discord_connection(&self, config: SharedDiscordConfig, outbox: DiscordOutbox) {
        let _ = self.discord.set((config, outbox));
    }

    pub(crate) fn declaration(&self, name: &str) -> Option<&'static CommandDeclaration> {
        self.commands.read().unwrap().get(name).map(|command| command.declaration())
    }

    pub fn register<T, Args>(&self, command: T)
    where
        T: Command<Args> + 'static,
        Args: CommandArgs,
    {
        let name = (Args::DECLARATION.name)().to_lowercase();
        let mut commands = self.commands.write().unwrap();
        if commands.contains_key(&name) {
            serror!("Duplicate command registration: {name}");
            return;
        }
        commands.insert(name, Arc::new(CommandHandler::new(command)));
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

        let mut groups = BTreeMap::<_, Vec<String>>::new();
        let mut seen_sources = BTreeSet::new();

        for command in self.commands.read().unwrap().values() {
            let sources = command.sources();
            if !show_all && !sources.accepts(&source) {
                continue;
            }

            groups.entry(command.group()).or_default().push(command.help(show_emojis, show_all));
            if show_all {
                seen_sources.insert(sources);
            }
        }

        if groups.is_empty() {
            return;
        }
        let fields = groups.into_iter().map(|(group, lines)| (group, lines.join("\n")));
        let footer = seen_sources.into_iter().map(|sources| sources.legend(show_emojis)).collect::<Vec<_>>().join(" | ");

        match source {
            CommandSource::Discord => {
                if let Some((config, outbox)) = self.discord.get() {
                    let mut embed = serenity::all::CreateEmbed::new()
                        .title(title)
                        .description(content)
                        .footer(serenity::all::CreateEmbedFooter::new(footer))
                        .color(0x3498db);

                    for (name, text) in fields {
                        embed = embed.field(name, text, false);
                    }

                    outbox.send(config.general_chat_channel_id, serenity::all::CreateMessage::new().embed(embed));
                }
            }
            CommandSource::GameChat | CommandSource::ServerConsole | CommandSource::ClientConsole => {
                let body = fields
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
    ) -> Result<(), CommandError> {
        let executed_from_console = matches!(req.source, CommandSource::ServerConsole | CommandSource::ClientConsole);
        if !authorized_dispatch(command.declaration(), req) {
            return Err(CommandError::Rejected("Command requires server authorization".into()));
        }

        let sources = command.sources();
        if !sources.accepts(&req.source) {
            let allowed = sources.allowed().map(|source| source.to_string()).collect::<Vec<_>>().join(" or ");
            let rejection_reason = format!("Command '{}' must be executed from {}, but request source was {}", req.name, allowed, req.source);
            if !executed_from_console {
                self.broadcaster.publish(format!("Error: {rejection_reason}").into());
            }
            return Err(CommandError::Rejected(rejection_reason));
        }

        command.execute(req).await?;
        if !executed_from_console {
            sinfo!(
                "User '{}' executed command '{} {}'",
                req.actor.display_name,
                req.name,
                req.raw_args
            );
        }

        Ok(())
    }
}

#[async_trait]
impl Subscriber<GameEvent> for CommandSubscriber {
    fn identifier(&self) -> &'static str {
        "CommandSubscriber"
    }

    async fn on_event(&mut self, event: &GameEvent) {
        let GameEvent::CommandRequestEvent(req) = event else { return };
        if req.name == "help" {
            self.send_help(req.source.clone(), req.args.iter().any(|arg| arg == "--all"));
            return;
        }

        let handler = self.commands.read().unwrap().get(&req.name).cloned();
        let result = if let Some(command) = handler {
            self.handle_command(command.as_ref(), req).await
        } else {
            self.broadcaster.publish(format!(
                "User '{}' attempted to execute non-existent command '{}'.",
                req.actor.display_name, req.name
            ).into());
            Err(CommandError::Rejected(format!("Command '{}' does not exist", req.name)))
        };
        self.game_event_publisher.publish(match result {
            Ok(()) => GameEvent::CommandExecutedEvent(req.clone()),
            Err(CommandError::Rejected(rejection_reason)) => {
                swarn!("Command '{}' rejected: {}", req.name, rejection_reason);
                GameEvent::CommandRejectedEvent(CommandRejected { request: req.clone(), rejection_reason })
            }
            Err(CommandError::Failed(error)) => {
                serror!("Command '{}' failed: {}", req.name, error);
                if req.source == CommandSource::GameChat {
                    crate::unchained::features::native_chat::send_ingame_message(error.clone(), None);
                }
                GameEvent::CommandFailedEvent(CommandFailed { request: req.clone(), error })
            }
        });
    }

    async fn on_tick(&mut self) {
        let commands: Vec<_> = self.commands.read().unwrap().values().cloned().collect();
        for command in commands {
            command.on_tick().await;
        }
    }
}

fn authorized_dispatch(d: &CommandDeclaration, req: &CommandRequest) -> bool {
    if let ActorIdentity::AuthorizedRpcPlayer { command_type, .. } = &req.actor.identity {
        return d.rpc.is_some() && (d.args)() == *command_type;
    }
    if d.rpc.is_none() { return true; }
    match (&req.source, &req.actor.identity) {
        (CommandSource::ServerConsole, ActorIdentity::ServerConsole) => true,
        (CommandSource::Discord, ActorIdentity::DiscordUser { roles, .. }) => {
            matches!(d.rpc, Some(RpcRole::Required(role)) if roles.iter().any(|r| r == role))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use crate::unchained::commands::CommandResult;
    use crate::unchained::test_utils::{
        mock_actor, mock_command_request, TestArgs, TestCommand,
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
    async fn invalid_arguments_publish_only_a_rejection() {
        let (mut subscriber, _, mut events) = subscriber();
        subscriber.register(TestCommand);
        let req = mock_command_request(mock_actor("TestUser"), "test", vec!["hello".into()]);
        subscriber.on_event(&GameEvent::CommandRequestEvent(req)).await;
        let GameEvent::CommandRejectedEvent(rejected) = events.try_recv().unwrap() else {
            panic!("invalid arguments must not report successful execution");
        };
        assert_eq!(rejected.request.raw_args, "hello");
        assert!(rejected.rejection_reason.to_lowercase().contains("flag"), "{}", rejected.rejection_reason);
        assert!(events.try_recv().is_err());
    }

    #[unchained_plugin_proc_macros::game_command(input(chat, console), name = "setbool", about = "sets a bool when executed")]
    #[derive(Parser, Debug)]
    struct SetBoolArgs {}

    struct SetBoolCommand {
        executed: Arc<AtomicBool>,
    }

    #[async_trait]
    impl Command<SetBoolArgs> for SetBoolCommand {
        async fn execute(&self, _args: SetBoolArgs, _command: &CommandRequest) -> CommandResult {
            self.executed.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn game_info_derives_admin_and_host_console_requirements() {
        use crate::unchained::modules::game_info::GameInfoCommand;
        let handler = CommandHandler::new(GameInfoCommand);
        assert_eq!(handler.declaration().rpc, Some(RpcRole::Required("admin")));
        assert!(handler.sources().accepts(&CommandSource::ServerConsole));
        assert!(!handler.sources().accepts(&CommandSource::ClientConsole));
        assert!(!handler.sources().accepts(&CommandSource::GameChat));
        assert!(!handler.sources().accepts(&CommandSource::Discord));
    }

    #[tokio::test]
    async fn remote_console_executes_only_the_server_authorized_handler() {
        use std::any::TypeId;

        #[unchained_plugin_proc_macros::game_command(input(console), role = "referee", name = "rpc-test")]
        #[derive(Parser)]
        struct RpcArgs {
            message: String,
        }
        struct RpcTest(Arc<AtomicBool>);
        #[async_trait]
        impl Command<RpcArgs> for RpcTest {
            async fn execute(&self, args: RpcArgs, _: &CommandRequest) -> CommandResult {
                assert_eq!(args.message, "two words");
                self.0.store(true, Ordering::SeqCst);
                Ok(())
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
        assert!(handler.help(false, false).contains("[referee]"));
        subscriber.handle_command(&handler, &req).await.unwrap();
        assert!(executed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn shared_subscriber_dispatches_registered_command() {
        let (subscriber, _, mut events) = subscriber();
        let setbool_executed = Arc::new(AtomicBool::new(false));
        let mut listener = subscriber.clone();
        subscriber.register(SetBoolCommand {
            executed: setbool_executed.clone(),
        });
        let sources = subscriber.declaration("setbool").unwrap().sources;
        assert!(sources.accepts(&CommandSource::ServerConsole));
        assert!(sources.accepts(&CommandSource::ClientConsole));
        assert!(sources.accepts(&CommandSource::GameChat));
        assert!(!sources.accepts(&CommandSource::Discord));
        assert!(subscriber.declaration("unknown").is_none());
        let actor = mock_actor("TestUser");
        let req = mock_command_request(actor, "setbool", vec![]);
        let event = GameEvent::CommandRequestEvent(req);
        listener.on_event(&event).await;

        assert!(setbool_executed.load(Ordering::SeqCst));
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandExecutedEvent(cmd)) if cmd.name == "setbool"));
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn shared_subscriber_forwards_ticks() {
        #[unchained_plugin_proc_macros::game_command(input(any), name = "tick")]
        #[derive(Parser, Debug)]
        struct TickArgs {}

        struct TickCommand {
            ticked: Arc<AtomicBool>,
        }
        #[async_trait]
        impl Command<TickArgs> for TickCommand {
            async fn execute(&self, _args: TickArgs, _command: &CommandRequest) -> CommandResult { Ok(()) }
            async fn on_tick(&self) {
                self.ticked.store(true, Ordering::SeqCst);
            }
        }

        let ticked = Arc::new(AtomicBool::new(false));
        let (mut subscriber, _, _) = subscriber();
        subscriber.register(TickCommand { ticked: ticked.clone() });

        subscriber.on_tick().await;
        assert!(ticked.load(Ordering::SeqCst));
    }

    #[test]
    fn discord_requires_the_declared_role_and_cannot_inherit_native_access() {
        let handler = CommandHandler::new(crate::unchained::modules::cmd::CmdCommand);
        let mut req = mock_command_request(mock_actor("Admin"), "cmd", vec![]);
        req.source = CommandSource::Discord;
        let discord = |roles| ActorIdentity::DiscordUser {
            user_id: serenity::all::UserId::new(1),
            display_name: "Admin".into(),
            roles,
        };
        req.actor.identity = discord(vec!["moderator".into()]);
        assert!(!authorized_dispatch(handler.declaration(), &req));
        req.actor.identity = discord(vec!["admin".into()]);
        let declaration = handler.declaration();
        assert!(authorized_dispatch(declaration, &req));
        let inherited = CommandDeclaration { rpc: Some(RpcRole::Inherit), ..*declaration };
        assert!(!authorized_dispatch(&inherited, &req));
    }

    #[test_case::test_case(CommandSource::GameChat; "game_chat")]
    #[test_case::test_case(CommandSource::Discord; "discord")]
    #[tokio::test]
    async fn console_only_command_rejects_remote_sources(source: CommandSource) {
        use crate::unchained::modules::mod_list::{ListModsArgs, ListModsCommand};
        let (subscriber, _, _) = subscriber();
        let command = CommandHandler::<ListModsCommand, ListModsArgs>::new(ListModsCommand);
        let mut request = mock_command_request(mock_actor("Console"), "mod-list", vec![]);
        request.source = source;
        let Err(CommandError::Rejected(reason)) = subscriber.handle_command(&command, &request).await else {
            panic!("expected source rejection");
        };
        assert!(reason.contains("must be executed from ServerConsole"));
    }

    #[test_case::test_case(CommandSource::GameChat, false; "game chat")]
    #[test_case::test_case(CommandSource::GameChat, true; "game chat all")]
    #[test_case::test_case(CommandSource::Discord, false; "discord does not broadcast")]
    #[tokio::test]
    async fn help_filters_commands_and_routes_output(source: CommandSource, show_all: bool) {
        #[unchained_plugin_proc_macros::game_command(input(discord), name = "discord_only", about = "Discord only command")]
        #[derive(Parser, Debug)]
        struct DiscordOnlyArgs {}
        struct DiscordOnlyCommand;
        #[async_trait]
        impl Command<DiscordOnlyArgs> for DiscordOnlyCommand {
            async fn execute(&self, _args: DiscordOnlyArgs, _command: &CommandRequest) -> CommandResult { Ok(()) }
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
