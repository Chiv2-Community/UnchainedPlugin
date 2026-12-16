use std::sync::{Arc, LazyLock};
use std::time::Duration;
use crate::unchained::events::{
    broadcast::BroadcastMessage,
    broadcast_message::{console::ConsoleChatBroadcastSubscriber, game_chat::InGameChatBroadcastSubscriber},
    bus::{EventBus, EventPublisher},
    models::GameEvent,
};
use crate::unchained::modules::{
    chat::ChatRelaySubscriber, cmd::CmdCommand, command::CommandSubscriber,
    event_broadcast::EventBroadcastSubscriber, game_info::GameInfoCommand,
    mod_list_maps::ListModMapsCommand, say::SayCommand, stats::StatsTrackerSubscriber, vote::Voting,
};
#[cfg(feature = "mod_management")]
use crate::unchained::modules::{mod_dump::DumpModsCommand, mod_list::ListModsCommand};

pub static EVENT_SYSTEM: LazyLock<UnchainedEventSystem> = LazyLock::new(init_event_system);

pub struct UnchainedEventSystem {
    pub game_event_bus: Arc<EventBus<GameEvent>>,
    pub game_event_publisher: EventPublisher<GameEvent>,

    pub message_broadcast_event_bus: Arc<EventBus<BroadcastMessage>>,
    pub message_broadcast_event_publisher: EventPublisher<BroadcastMessage>,

    pub command_subscriber: CommandSubscriber,
}

pub fn init_event_system() -> UnchainedEventSystem {
    // Clients never run initialize_subscribers. Install chat logging before the bus starts.
    let game_event_bus = Arc::new(EventBus::with_subscriber(ChatRelaySubscriber));
    let message_broadcast_event_bus = Arc::new(EventBus::new());
    // Only servers install voting, presence batches and the Discord dashboard.
    let tick_rate = crate::CLI_ARGS.get().is_none_or(|args| args.is_server())
        .then_some(Duration::from_millis(100));
    let game_event_publisher = game_event_bus.start(tick_rate);
    let message_broadcast_event_publisher = message_broadcast_event_bus.start(None);

    let command_subscriber = CommandSubscriber::new(
        &message_broadcast_event_publisher,
        &game_event_publisher,
    );

    UnchainedEventSystem {
        game_event_bus,
        game_event_publisher,
        message_broadcast_event_bus,
        message_broadcast_event_publisher,
        command_subscriber,
    }
}

pub async fn initialize_subscribers() {
    let game = &EVENT_SYSTEM.game_event_bus;
    let messages = &EVENT_SYSTEM.message_broadcast_event_bus;
    let broadcast = &EVENT_SYSTEM.message_broadcast_event_publisher;
    let commands = &EVENT_SYSTEM.command_subscriber;
    let voting = Voting::new(&EVENT_SYSTEM.game_event_publisher, broadcast);
    voting.register_commands(commands);
    let stats = StatsTrackerSubscriber::new("stats.json", broadcast);
    stats.register_commands(commands);
    commands.register(CmdCommand);
    #[cfg(feature = "server_registration")]
    if !crate::cli_args().no_validate_players {
        commands.register(crate::unchained::modules::refresh_auth_keys::RefreshAuthKeys);
    }
    commands.register(SayCommand::new(broadcast));
    #[cfg(feature = "mod_management")]
    commands.register(DumpModsCommand);
    commands.register(GameInfoCommand);
    #[cfg(feature = "server_registration")]
    {
        use crate::unchained::modules::administration_roles::{AddRole, RemoveRole};
        commands.register(AddRole);
        commands.register(RemoveRole);
    }

    messages.subscribe(ConsoleChatBroadcastSubscriber {}).await;
    messages.subscribe(InGameChatBroadcastSubscriber).await;
    game.subscribe(voting).await;
    game.subscribe(EventBroadcastSubscriber::new(broadcast)).await;
    game.subscribe(stats).await;
    initialize_console_commands().await;
}

/// Both instances expose diagnostics. Only start reading stdin once requests
/// can reach the subscriber, including any server-only handlers.
pub(crate) async fn initialize_console_commands() {
    let subscriber = EVENT_SYSTEM.command_subscriber.clone();
    subscriber.register(ListModMapsCommand);
    #[cfg(feature = "mod_management")]
    subscriber.register(ListModsCommand);
    if !EVENT_SYSTEM.game_event_bus.subscribe(subscriber).await {
        return;
    }
    std::thread::spawn(|| super::console_input::ConsoleInput::Stdin.read_lines(std::io::stdin().lock()));
    #[cfg(feature = "rcon_commands")]
    if let Some(port) = crate::cli_args().rcon_port {
        std::thread::spawn(move || super::rcon::listen(port));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::events::{bus::Subscriber, models::CommandActor};
    use crate::unchained::test_utils::{mock_actor, mock_command_request};

    #[tokio::test]
    async fn registered_vote_commands_share_state_and_report_failure() {
        let (broadcast, _) = EventPublisher::channel();
        let (publisher, mut events) = EventPublisher::channel();
        let mut commands = CommandSubscriber::new(&broadcast, &publisher);
        Voting::new(&publisher, &broadcast).register_commands(&commands);
        let vote = mock_command_request(mock_actor("Player"), "vote", vec!["next-map".into()]);
        commands.on_event(&GameEvent::CommandRequestEvent(vote)).await;
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandExecutedEvent(_))));
        let mut cancel = mock_command_request(CommandActor::console(true), "cancel", vec![]);
        cancel.source = crate::unchained::commands::CommandSource::ServerConsole;
        let event = GameEvent::CommandRequestEvent(cancel);
        commands.on_event(&event).await;
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandExecutedEvent(_))));
        commands.on_event(&event).await;
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandFailedEvent(f)) if f.error == "No active vote"));
        assert!(events.try_recv().is_err());
    }
}
