//! Dispatch [commands](crate::unchained::commands) and publish their outcomes on the game event bus.
use crate::unchained::commands::{Command, CommandArgs, CommandDeclaration, CommandError, CommandHandler, ErasedCommand};
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::events::models::{
    ActorIdentity, CommandFailed, CommandRejected, CommandRequest, CommandSource, GameEvent, RejectionReason,
};
use async_trait::async_trait;
use std::sync::{Arc, RwLock};
use std::collections::{btree_map::Entry, BTreeMap};
#[cfg(feature = "discord_integration")]
use crate::unchained::events::broadcast_message::discord::DiscordChat;

type Handlers = BTreeMap<String, Arc<dyn ErasedCommand>>;

#[derive(Clone)]
pub struct CommandSubscriber {
    // Native hooks look up commands synchronously. Never hold this lock across an await.
    commands: Arc<RwLock<Handlers>>,
    broadcaster: EventPublisher<BroadcastMessage>,
    game_event_publisher: EventPublisher<GameEvent>,
    #[cfg(feature = "discord_integration")]
    discord: Arc<std::sync::OnceLock<BTreeMap<u64, DiscordChat>>>,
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
            #[cfg(feature = "discord_integration")]
            discord: Arc::default(),
        }
    }

    fn handler(&self, name: &str) -> Option<Arc<dyn ErasedCommand>> {
        self.commands.read().unwrap().get(name).cloned()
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
        match commands.entry(name) {
            Entry::Vacant(slot) => { slot.insert(Arc::new(CommandHandler::new(command))); }
            Entry::Occupied(slot) => serror!("Duplicate command registration: {}", slot.key()),
        }
    }

    fn help(&self, source: CommandSource, show_all: bool) -> Option<BroadcastMessage> {
        let mut groups = BTreeMap::<_, String>::new();
        for command in self.commands.read().unwrap().values() {
            if show_all || command.declaration().sources.contains(&source) {
                let group = groups.entry(command.group()).or_default();
                if !group.is_empty() {
                    group.push('\n');
                }
                group.push_str(&command.help(source, show_all));
            }
        }
        if groups.is_empty() {
            return None;
        }
        let title = if show_all { "All available commands".into() } else { format!("Available commands for {source}") };
        let mut help = BroadcastMessage::new().title(title).color(0x3498db);
        for (group, lines) in groups {
            help = help.field(group, lines);
        }
        Some(help)
    }

    fn send_help(&self, req: &CommandRequest) {
        let Some(help) = self.help(req.source, req.args.iter().any(|arg| arg == "--all")) else { return };
        match req.source {
            CommandSource::Discord => {
                #[cfg(feature = "discord_integration")]
                self.reply_discord(req, help);
            }
            CommandSource::GameChat => crate::unchained::features::native_chat::send_ingame_message(help.to_plain_text(), None),
            CommandSource::ServerConsole | CommandSource::ClientConsole => sinfo!("{}", help.to_plain_text()),
        }
    }

    async fn respond_to_denial(&self, req: &CommandRequest) {
        let Some(handler) = self.handler(&req.name) else { return };
        let Some(reply) = handler.on_unauthorized(req).await else { return };
        match &req.actor.identity {
            ActorIdentity::DiscordUser { .. } => {
                #[cfg(feature = "discord_integration")]
                self.reply_discord(req, crate::rich_text!("**{}**: {}", req.actor.display_name, reply).into());
            }
            ActorIdentity::GamePlayer { player_id } | ActorIdentity::AuthorizedRpcPlayer { player_id, .. } => {
                crate::unchained::features::native_chat::send_player_message(*player_id, reply);
            }
            ActorIdentity::ServerConsole | ActorIdentity::ClientConsole => sinfo!("{reply}"),
        }
    }

    async fn dispatch(&self, req: &CommandRequest) -> GameEvent {
        let Some(handler) = self.handler(&req.name) else {
            self.broadcaster.publish(format!(
                "User '{}' attempted to execute non-existent command '{}'.",
                req.actor.display_name, req.name
            ).into());
            return req.clone().rejected(RejectionReason::InvalidInput(format!("Command '{}' does not exist", req.name)));
        };
        match handler.execute(req).await {
            Ok(()) => {
                if !req.source.is_console() {
                    sinfo!("User '{}' executed command '{} {}'", req.actor.display_name, req.name, req.raw_args);
                }
                GameEvent::CommandExecutedEvent(req.clone())
            }
            Err(CommandError::Rejected(reason)) => req.clone().rejected(reason),
            Err(CommandError::Failed(error)) => {
                serror!("Command '{}' failed: {}", req.name, error);
                if req.source == CommandSource::GameChat {
                    crate::unchained::features::native_chat::send_ingame_message(error.clone(), None);
                }
                GameEvent::CommandFailedEvent(CommandFailed { request: req.clone(), error })
            }
        }
    }
}

#[cfg(feature = "discord_integration")]
impl CommandSubscriber {
    pub(crate) fn set_discord_channels(&self, channels: BTreeMap<u64, DiscordChat>) {
        let _ = self.discord.set(channels);
    }

    pub(crate) fn discord_channel(&self, channel_id: u64) -> Option<&DiscordChat> {
        self.discord.get()?.get(&channel_id)
    }

    fn reply_discord(&self, req: &CommandRequest, message: BroadcastMessage) {
        let ActorIdentity::DiscordUser { channel_id, .. } = req.actor.identity else { return };
        if let Some(chat) = self.discord_channel(channel_id) {
            chat.send((&message).into());
        }
    }
}

#[async_trait]
impl Subscriber<GameEvent> for CommandSubscriber {
    async fn on_event(&mut self, event: &GameEvent) {
        match event {
            GameEvent::CommandRejectedEvent(CommandRejected {
                request, rejection_reason: RejectionReason::Unauthorized(_),
            }) => self.respond_to_denial(request).await,
            GameEvent::CommandRequestEvent(req) if req.name == "help" => self.send_help(req),
            GameEvent::CommandRequestEvent(req) => self.game_event_publisher.publish(self.dispatch(req).await),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use crate::unchained::commands::{CommandResult, RpcRole};
    use crate::unchained::test_utils::{
        mock_actor, mock_command_request, TestArgs, TestCommand,
    };
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
    use tokio::sync::mpsc::UnboundedReceiver;

    fn subscriber() -> (CommandSubscriber, UnboundedReceiver<BroadcastMessage>, UnboundedReceiver<GameEvent>) {
        let (broadcast, messages) = EventPublisher::channel();
        let (publisher, events) = EventPublisher::channel();
        let subscriber = CommandSubscriber::new(&broadcast, &publisher);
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
        assert!(matches!(rejected.rejection_reason, RejectionReason::InvalidInput(reason) if reason.contains("does not exist")));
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
        assert!(matches!(rejected.rejection_reason, RejectionReason::InvalidInput(reason) if reason.to_lowercase().contains("flag")));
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
        assert_eq!(handler.declaration().sources, [CommandSource::ServerConsole]);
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
        let mut req = mock_command_request(mock_actor("Player"), "rpc-test", vec!["two words".into()]);
        req.source = CommandSource::ClientConsole;
        assert!(handler.execute(&req).await.is_err());
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id: 10, principal: None, command_type: TypeId::of::<TestArgs>() };
        assert!(handler.execute(&req).await.is_err());
        assert!(!executed.load(Ordering::SeqCst));
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id: 10, principal: None, command_type: TypeId::of::<RpcArgs>() };
        assert!(handler.help(req.source, false).contains("[referee]"));
        handler.execute(&req).await.unwrap();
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
        assert_eq!(sources, [CommandSource::ServerConsole, CommandSource::ClientConsole, CommandSource::GameChat]);
        assert!(subscriber.declaration("unknown").is_none());
        let actor = mock_actor("TestUser");
        let req = mock_command_request(actor, "setbool", vec![]);
        let event = GameEvent::CommandRequestEvent(req);
        listener.on_event(&event).await;

        assert!(setbool_executed.load(Ordering::SeqCst));
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandExecutedEvent(cmd)) if cmd.name == "setbool"));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn discord_requires_the_declared_role_and_cannot_inherit_native_access() {
        let handler = CommandHandler::new(crate::unchained::modules::cmd::CmdCommand);
        let mut req = mock_command_request(mock_actor("Admin"), "cmd", vec![]);
        req.source = CommandSource::Discord;
        let discord = |roles| ActorIdentity::DiscordUser {
            user_id: 1,
            channel_id: 2,
            roles,
        };
        req.actor.identity = discord(vec!["moderator".into()]);
        assert!(!handler.declaration().has_grant(&req));
        req.actor.identity = discord(vec!["admin".into()]);
        let declaration = handler.declaration();
        assert!(declaration.has_grant(&req));
        let inherited = CommandDeclaration { rpc: Some(RpcRole::Inherit), ..*declaration };
        assert!(!inherited.has_grant(&req));
    }

    #[tokio::test]
    async fn listmodmaps_stays_local_on_consoles_and_requires_discord_admin() {
        use crate::unchained::modules::mod_list_maps::ListModMapsCommand;
        let command = CommandHandler::new(ListModMapsCommand);
        let mut request = mock_command_request(mock_actor("Console"), "listmodmaps", vec![]);
        let Err(CommandError::Rejected(RejectionReason::Unauthorized(reason))) = command.execute(&request).await else {
            panic!("expected source rejection");
        };
        assert!(reason.contains("must be executed from ServerConsole"));
        let declaration = command.declaration();
        assert!(declaration.rpc.is_none());
        assert!(declaration.sources.contains(&CommandSource::Discord));
        for server in [false, true] {
            request.source = CommandSource::console(server);
            request.actor = crate::unchained::events::models::CommandActor::console(server);
            assert!(declaration.sources.contains(&request.source));
            assert!(declaration.has_grant(&request));
        }
        request.source = CommandSource::Discord;
        for role in ["moderator", "admin"] {
            request.actor.identity = ActorIdentity::DiscordUser { user_id: 1, channel_id: 2, roles: vec![role.into()] };
            assert_eq!(declaration.has_grant(&request), role == "admin");
        }
    }

    #[test_case::test_case(CommandSource::GameChat, false; "game chat")]
    #[test_case::test_case(CommandSource::GameChat, true; "game chat all")]
    #[test_case::test_case(CommandSource::Discord, false; "discord")]
    #[test_case::test_case(CommandSource::ClientConsole, false; "client console")]
    fn help_filters_commands_and_uses_the_source_prefix(source: CommandSource, show_all: bool) {
        let (subscriber, _, _) = subscriber();
        subscriber.register(TestCommand);
        subscriber.register(crate::unchained::modules::cmd::CmdCommand);
        let text = subscriber.help(source, show_all).unwrap().to_plain_text();
        assert!(!text.contains("\n\n"));
        assert!(text.contains("test <message> <flag>"));
        assert_eq!(text.contains("!test"), source != CommandSource::ClientConsole);
        assert_eq!(text.contains("!cmd"), show_all || source == CommandSource::Discord);
        assert_eq!(text.contains("[Server Console+Discord] [admin]"), show_all);
        assert_eq!(text.contains("[Global]"), show_all);
    }
}
