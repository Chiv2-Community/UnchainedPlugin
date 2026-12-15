//! Dispatch [commands](crate::unchained::commands) and publish their outcomes on the game event bus.
use crate::unchained::commands::{Command, CommandArgs, CommandDeclaration, CommandError, CommandHandler, ErasedCommand, RpcRole};
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::events::models::{
    ActorIdentity, CommandFailed, CommandRejected, CommandRequest, CommandSource, GameEvent, RejectionReason,
};
use async_trait::async_trait;
use std::sync::{Arc, OnceLock, RwLock};
use std::collections::BTreeMap;
use crate::unchained::events::broadcast_message::discord::DiscordChat;

type Handlers = BTreeMap<String, Arc<dyn ErasedCommand>>;

#[derive(Clone)]
pub struct CommandSubscriber {
    // Native hooks look up commands synchronously. Never hold this lock across an await.
    commands: Arc<RwLock<Handlers>>,
    broadcaster: EventPublisher<BroadcastMessage>,
    game_event_publisher: EventPublisher<GameEvent>,
    discord: Arc<OnceLock<BTreeMap<u64, DiscordChat>>>,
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

    pub(crate) fn set_discord_channels(&self, channels: BTreeMap<u64, DiscordChat>) {
        let _ = self.discord.set(channels);
    }

    fn discord_channel(&self, req: &CommandRequest) -> Option<&DiscordChat> {
        let ActorIdentity::DiscordUser { channel_id, .. } = req.actor.identity else { return None };
        self.discord.get()?.get(&channel_id)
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

    fn help(&self, source: CommandSource, show_all: bool) -> Option<BroadcastMessage> {
        let mut groups = BTreeMap::<_, Vec<String>>::new();
        for command in self.commands.read().unwrap().values() {
            if show_all || command.declaration().sources.contains(&source) {
                groups.entry(command.group()).or_default().push(command.help(source, show_all));
            }
        }
        if groups.is_empty() {
            return None;
        }
        let title = if show_all { "All available commands".into() } else { format!("Available commands for {source}") };
        let mut help = BroadcastMessage::new().title(title).color(0x3498db);
        for (group, lines) in groups {
            help = help.field(group, lines.join("\n"));
        }
        Some(help)
    }

    fn send_help(&self, req: &CommandRequest) {
        let Some(help) = self.help(req.source, req.args.iter().any(|arg| arg == "--all")) else { return };
        match req.source {
            CommandSource::Discord => {
                if let Some(chat) = self.discord_channel(req) {
                    chat.send((&help).into());
                }
            }
            CommandSource::GameChat => crate::unchained::features::native_chat::send_ingame_message(help.to_plain_text(), None),
            CommandSource::ServerConsole | CommandSource::ClientConsole => sinfo!("{}", help.to_plain_text()),
        }
    }

    async fn respond_to_denial(&self, req: &CommandRequest) {
        let handler = self.commands.read().unwrap().get(&req.name).cloned();
        let Some(handler) = handler else { return };
        let Some(reply) = handler.on_unauthorized(req).await else { return };
        match &req.actor.identity {
            ActorIdentity::DiscordUser { .. } => {
                if let Some(chat) = self.discord_channel(req) {
                    let message = BroadcastMessage::from(crate::rich_text!("**{}**: {}", req.actor.display_name, reply));
                    chat.send((&message).into());
                }
            }
            ActorIdentity::GamePlayer { player_id } | ActorIdentity::AuthorizedRpcPlayer { player_id, .. } => {
                crate::unchained::features::native_chat::send_player_message(*player_id, reply);
            }
            ActorIdentity::ServerConsole | ActorIdentity::ClientConsole => sinfo!("{reply}"),
        }
    }

    async fn handle_command(
        &self,
        command: &dyn ErasedCommand,
        req: &CommandRequest,
    ) -> Result<(), CommandError> {
        let declaration = command.declaration();
        if !authorized_dispatch(declaration, req) {
            return Err(CommandError::Rejected(RejectionReason::Unauthorized("Missing command grant".into())));
        }

        let sources = declaration.sources;
        if !sources.contains(&req.source) {
            let allowed = sources.iter().map(|source| source.to_string()).collect::<Vec<_>>().join(" or ");
            let rejection_reason = format!("Command '{}' must be executed from {}, but request source was {}", req.name, allowed, req.source);
            return Err(CommandError::Rejected(RejectionReason::Unauthorized(rejection_reason)));
        }

        command.execute(req).await?;
        if !req.source.is_console() {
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
    async fn on_event(&mut self, event: &GameEvent) {
        let req = match event {
            GameEvent::CommandRejectedEvent(CommandRejected {
                request, rejection_reason: RejectionReason::Unauthorized(_),
            }) => return self.respond_to_denial(request).await,
            GameEvent::CommandRequestEvent(req) => req,
            _ => return,
        };
        if req.name == "help" {
            self.send_help(req);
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
            Err(CommandError::Rejected(RejectionReason::InvalidInput(format!("Command '{}' does not exist", req.name))))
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
}

fn authorized_dispatch(d: &CommandDeclaration, req: &CommandRequest) -> bool {
    if req.source == CommandSource::Discord {
        let ActorIdentity::DiscordUser { roles, .. } = &req.actor.identity else { return false };
        let required = match d.rpc {
            Some(RpcRole::Inherit) => return false,
            Some(RpcRole::Required(role)) => Some(role),
            None => d.discord_role,
        };
        return required.is_none_or(|role| roles.iter().any(|r| r == role));
    }
    if let ActorIdentity::AuthorizedRpcPlayer { command_type, .. } = &req.actor.identity {
        return d.rpc.is_some() && d.command_type == *command_type;
    }
    d.rpc.is_none() || matches!((&req.source, &req.actor.identity),
        (CommandSource::ServerConsole, ActorIdentity::ServerConsole))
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
        let (subscriber, _, _) = subscriber();
        let mut req = mock_command_request(mock_actor("Player"), "rpc-test", vec!["two words".into()]);
        req.source = CommandSource::ClientConsole;
        assert!(subscriber.handle_command(&handler, &req).await.is_err());
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id: 10, command_type: TypeId::of::<TestArgs>() };
        assert!(subscriber.handle_command(&handler, &req).await.is_err());
        assert!(!executed.load(Ordering::SeqCst));
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer { player_id: 10, command_type: TypeId::of::<RpcArgs>() };
        assert!(handler.help(req.source, false).contains("[referee]"));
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
        assert!(!authorized_dispatch(handler.declaration(), &req));
        req.actor.identity = discord(vec!["admin".into()]);
        let declaration = handler.declaration();
        assert!(authorized_dispatch(declaration, &req));
        let inherited = CommandDeclaration { rpc: Some(RpcRole::Inherit), ..*declaration };
        assert!(!authorized_dispatch(&inherited, &req));
    }

    #[tokio::test]
    async fn listmodmaps_stays_local_on_consoles_and_requires_discord_admin() {
        use crate::unchained::modules::mod_list_maps::ListModMapsCommand;
        let (subscriber, _, _) = subscriber();
        let command = CommandHandler::new(ListModMapsCommand);
        let mut request = mock_command_request(mock_actor("Console"), "listmodmaps", vec![]);
        let Err(CommandError::Rejected(RejectionReason::Unauthorized(reason))) = subscriber.handle_command(&command, &request).await else {
            panic!("expected source rejection");
        };
        assert!(reason.contains("must be executed from ServerConsole"));
        let declaration = command.declaration();
        assert!(declaration.rpc.is_none());
        assert!(declaration.sources.contains(&CommandSource::Discord));
        for server in [false, true] {
            (request.source, request.actor) = crate::unchained::events::models::CommandActor::console(server);
            assert!(declaration.sources.contains(&request.source));
            assert!(authorized_dispatch(declaration, &request));
        }
        request.source = CommandSource::Discord;
        for role in ["moderator", "admin"] {
            request.actor.identity = ActorIdentity::DiscordUser { user_id: 1, channel_id: 2, roles: vec![role.into()] };
            assert_eq!(authorized_dispatch(declaration, &request), role == "admin");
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
