use std::sync::Arc;
use std::time::Duration;
use std::sync::LazyLock;
use tokio::sync::Mutex;
use crate::unchained::events::models::GameEvent;
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventBus, EventPublisher};
use crate::unchained::modules::vote::{CancelVoteCommand, NoCommand, VoteCommand, VotingState, YesCommand};
use crate::unchained::modules::votes::votemap::MapVote;
use crate::unchained::modules::votes::votebots::{AddBotsVote, NoBotsVote};
use crate::unchained::events::broadcast_message::console::ConsoleChatBroadcastSubscriber;
use crate::unchained::events::broadcast_message::game_chat::InGameChatBroadcastSubscriber;
use crate::unchained::modules::command::CommandSubscriber;
use crate::unchained::modules::chat::{ChatRelaySubscriber, GameChatSink, LoggingChatSink};
use crate::unchained::modules::killstreak::KillstreakSubscriber;
use crate::unchained::modules::event_broadcast::EventBroadcastSubscriber;
use crate::unchained::modules::stats::{StatsTrackerSubscriber, StatsTrackerState};
use crate::unchained::modules::duel::DuelManagerSubscriber;
use crate::unchained::modules::say::SayCommand;
use crate::unchained::modules::cmd::CmdCommand;
use crate::unchained::modules::votes::votespeed::SpeedVote;
use crate::unchained::modules::votes::votemod::ModVote;

use crate::unchained::modules::mod_dump::DumpModsCommand;
use crate::unchained::modules::game_info::GameInfoCommand;
use crate::unchained::modules::mod_list::ListModsCommand;
use crate::unchained::modules::mod_list_maps::ListModMapsCommand;
use crate::unchained::modules::votes::endmap::EndMapVote;
use crate::unchained::modules::votes::voterestartserver::RestartServerVote;

pub struct UnchainedEventSystem {
    // Used to distribute game events to various subscribers for arbitrary processing
    pub game_event_bus: Arc<EventBus<GameEvent>>,
    pub game_event_publisher: EventPublisher<GameEvent>,

    // Used to distribute message broadcasts to various subscribers to send messages to different backends
    pub message_broadcast_event_bus: Arc<EventBus<BroadcastMessage>>,
    pub message_broadcast_event_publisher: EventPublisher<BroadcastMessage>,

    pub chat_relay_subscriber: ChatRelaySubscriber,
    pub command_subscriber: CommandSubscriber,
}

pub static EVENT_SYSTEM: LazyLock<UnchainedEventSystem> = LazyLock::new(init_event_system);

pub fn init_event_system() -> UnchainedEventSystem {
    let chat_relay_subscriber = ChatRelaySubscriber::new(vec![
        Box::new(LoggingChatSink {}),
        Box::new(GameChatSink {})
    ]);
    // Clients never run initialize_subscribers. Install chat logging before the bus starts.
    let game_event_bus = Arc::new(EventBus::new_with_subscriber(
        Duration::from_millis(100), Box::new(chat_relay_subscriber.clone())
    ));
    let message_broadcast_event_bus = Arc::new(EventBus::new(Duration::from_millis(100)));

    let game_event_publisher = Arc::clone(&game_event_bus).start();
    let message_broadcast_event_publisher = Arc::clone(&message_broadcast_event_bus).start();

    let command_subscriber = CommandSubscriber::new(
        &message_broadcast_event_publisher,
        &game_event_publisher,
    );

    UnchainedEventSystem {
        game_event_bus,
        game_event_publisher,
        message_broadcast_event_bus,
        message_broadcast_event_publisher,
        chat_relay_subscriber,
        command_subscriber,
    }
}

pub async fn initialize_subscribers() {
    let game_event_bus = &EVENT_SYSTEM.game_event_bus;
    let broadcast_message_bus = &EVENT_SYSTEM.message_broadcast_event_bus;
    let game_event_publisher = &EVENT_SYSTEM.game_event_publisher;
    let broadcast_message_publisher = &EVENT_SYSTEM.message_broadcast_event_publisher;

    let commands = &EVENT_SYSTEM.command_subscriber;
    initialize_vote_commands(commands, broadcast_message_publisher, game_event_publisher);
    let stats_state = Arc::new(Mutex::new(StatsTrackerState::new("stats.json")));
    let stats = StatsTrackerSubscriber::new(stats_state, broadcast_message_publisher);
    stats.register_commands(commands);
    commands.register(CmdCommand);
    #[cfg(feature = "server_registration")]
    if !crate::cli_args().no_validate_players {
        commands.register(crate::unchained::modules::refresh_auth_keys::RefreshAuthKeys);
    }
    commands.register(SayCommand::new(broadcast_message_publisher));
    commands.register(DumpModsCommand);
    commands.register(GameInfoCommand);

    let _ = broadcast_message_bus.subscribe(Box::new(ConsoleChatBroadcastSubscriber {})).await;
    let _ = broadcast_message_bus.subscribe(Box::new(InGameChatBroadcastSubscriber {})).await;

    let _ = game_event_bus.subscribe(Box::new(KillstreakSubscriber::new(broadcast_message_publisher))).await;
    let _ = game_event_bus.subscribe(Box::new(EventBroadcastSubscriber::new(broadcast_message_publisher))).await;
    let _ = game_event_bus.subscribe(Box::new(stats)).await;
    let _ = game_event_bus.subscribe(Box::new(DuelManagerSubscriber::new(broadcast_message_publisher))).await;
    initialize_console_commands().await;
}

/// Both instances expose diagnostics. Only start reading stdin once requests
/// can reach the subscriber, including any server-only handlers.
pub(crate) async fn initialize_console_commands() {
    let subscriber = EVENT_SYSTEM.command_subscriber.clone();
    subscriber.register(ListModMapsCommand);
    subscriber.register(ListModsCommand);
    if let Err(error) = EVENT_SYSTEM.game_event_bus.subscribe(Box::new(subscriber)).await {
        serror!("Cannot subscribe command handler: {error}");
        return;
    }
    #[cfg(feature = "cli_commands")]
    crate::unchained::commands::spawn_cli_handler();
    #[cfg(feature = "rcon_commands")]
    if crate::cli_args().is_server() {
        std::thread::spawn(crate::unchained::features::rcon::handle_rcon);
    }
}

fn initialize_vote_commands(commands: &CommandSubscriber, broadcast: &'static EventPublisher<BroadcastMessage>, game_event_publisher: &'static EventPublisher<GameEvent>) {
    let mut state = VotingState::new();
    state.register(EndMapVote);
    state.register(MapVote);
    state.register(AddBotsVote);
    state.register(NoBotsVote);
    state.register(SpeedVote);
    state.register(ModVote);
    state.register(RestartServerVote::new(game_event_publisher));
    let state = Arc::new(Mutex::new(state));
    commands.register(YesCommand::new(state.clone(), broadcast));
    commands.register(NoCommand::new(state.clone(), broadcast));
    commands.register(CancelVoteCommand { state: state.clone() });
    commands.register(VoteCommand::new(state, broadcast));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::events::{bus::Subscriber, models::CommandActor};
    use crate::unchained::test_utils::{mock_actor, mock_broadcaster, mock_command_request};

    #[tokio::test]
    async fn registered_vote_commands_share_state_and_report_failure() {
        let (broadcast, _) = mock_broadcaster();
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let publisher = Box::leak(Box::new(EventPublisher::new(tx)));
        let mut commands = CommandSubscriber::new(broadcast, publisher);
        initialize_vote_commands(&commands, broadcast, publisher);
        let vote = mock_command_request(mock_actor("Player"), "vote", vec!["next-map".into()]);
        commands.on_event(&GameEvent::CommandRequestEvent(vote)).await;
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandExecutedEvent(_))));
        let (source, actor) = CommandActor::console(true);
        let mut cancel = mock_command_request(actor, "cancel", vec![]);
        cancel.source = source;
        let event = GameEvent::CommandRequestEvent(cancel);
        commands.on_event(&event).await;
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandExecutedEvent(_))));
        commands.on_event(&event).await;
        assert!(matches!(events.try_recv(), Ok(GameEvent::CommandFailedEvent(f)) if f.error == "No active vote"));
        assert!(events.try_recv().is_err());
    }
}
