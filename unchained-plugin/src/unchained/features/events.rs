use std::sync::Arc;
use std::time::Duration;
use std::sync::LazyLock;
use tokio::sync::Mutex;
use crate::unchained::events::models::GameEvent;
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventBus, EventPublisher};
use crate::unchained::modules::vote::{NoCommand, SharedVotingState, VoteCommand, VotingState, YesCommand};
// use crate::unchained::modules::votes::votekick::KickVote;
use crate::unchained::modules::votes::votemap::MapVote;
use crate::unchained::modules::votes::votebots::{AddBotsVote, NoBotsVote};
use crate::unchained::events::broadcast_message::console::ConsoleChatBroadcastSubscriber;
use crate::unchained::events::broadcast_message::game_chat::InGameChatBroadcastSubscriber;
use crate::unchained::modules::command::CommandSubscriber;
use crate::unchained::modules::chat::{ChatRelaySubscriber, GameChatSink, LoggingChatSink};
use crate::unchained::modules::killstreak::KillstreakSubscriber;
use crate::unchained::modules::event_broadcast::EventBroadcastSubscriber;
use crate::unchained::modules::stats::{StatsTrackerSubscriber, StatsTrackerState, TopCommand, MyStatsCommand};
use crate::unchained::modules::duel::DuelManagerSubscriber;
use crate::unchained::modules::say::SayCommand;
use crate::unchained::modules::cmd::CmdCommand;
// use crate::unchained::modules::discord::admin_alert::AdminAlertModule;
// use crate::unchained::modules::discord::dashboard::DashboardSubscriber;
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
    pub command_subscriber: Arc<Mutex<CommandSubscriber>>,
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

    let command_subscriber = Arc::new(Mutex::new(CommandSubscriber::new(
        Box::leak(Box::new(message_broadcast_event_publisher.clone())),
        Box::leak(Box::new(game_event_publisher.clone()))
    )));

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
    let _ = &*EVENT_SYSTEM; // Ensure EVENT_SYSTEM is initialized
    let game_event_bus = &EVENT_SYSTEM.game_event_bus;
    let broadcast_message_bus = &EVENT_SYSTEM.message_broadcast_event_bus;
    let game_event_publisher = &EVENT_SYSTEM.game_event_publisher;
    let broadcast_message_publisher = &EVENT_SYSTEM.message_broadcast_event_publisher;

    {
        let mut command_subscriber = EVENT_SYSTEM.command_subscriber.lock().await;
        initialize_vote_commands(&mut command_subscriber, broadcast_message_publisher, game_event_publisher);

        // Discord ported commands
        let stats_state = Arc::new(Mutex::new(StatsTrackerState::new("stats.json")));
        command_subscriber.register(TopCommand::new(stats_state.clone(), broadcast_message_publisher));
        command_subscriber.register(MyStatsCommand::new(stats_state.clone(), broadcast_message_publisher));
        command_subscriber.register(CmdCommand);
        #[cfg(feature = "server_registration")]
        if crate::cli_args().is_server() && !crate::cli_args().no_validate_players {
            command_subscriber.register(crate::unchained::modules::refresh_auth_keys::RefreshAuthKeys);
        }
        command_subscriber.register(SayCommand::new(broadcast_message_publisher));
        command_subscriber.register(DumpModsCommand);
        command_subscriber.register(GameInfoCommand);
        #[cfg(feature = "server_registration")]
        {
            use crate::unchained::modules::administration_roles::{AddRole, RemoveRole};
            command_subscriber.register(AddRole);
            command_subscriber.register(RemoveRole);
        }
        command_subscriber.register(ListModsCommand);
        command_subscriber.register(ListModMapsCommand);
    }

    let _ = broadcast_message_bus.subscribe(Box::new(ConsoleChatBroadcastSubscriber {})).await;
    let _ = broadcast_message_bus.subscribe(Box::new(InGameChatBroadcastSubscriber {})).await;

    let _ = game_event_bus.subscribe(Box::new(EVENT_SYSTEM.command_subscriber.clone())).await;

    // Discord ported subscribers
    let stats_state = Arc::new(Mutex::new(StatsTrackerState::new("stats.json"))); // Need it again for subscriber
    let _ = game_event_bus.subscribe(Box::new(KillstreakSubscriber::new(broadcast_message_publisher))).await;
    let _ = game_event_bus.subscribe(Box::new(EventBroadcastSubscriber::new(broadcast_message_publisher))).await;
    let _ = game_event_bus.subscribe(Box::new(StatsTrackerSubscriber::new(stats_state, broadcast_message_publisher))).await;
    let _ = game_event_bus.subscribe(Box::new(DuelManagerSubscriber::new(broadcast_message_publisher))).await;

}

/// Sets up the minimal command surface exposed on *client* instances, where the
/// full `initialize_subscribers` (votes, server-oriented commands, MOTD, …) does
/// not run because it is driven by server-only `world_init`. Clients subscribe
/// the command subscriber to the game event bus and register only the
/// client-safe diagnostic commands (listmodmaps / mod-list).
pub async fn initialize_client_commands() {
    let _ = &*EVENT_SYSTEM; // Ensure EVENT_SYSTEM is initialized
    let game_event_bus = &EVENT_SYSTEM.game_event_bus;

    {
        let mut command_subscriber = EVENT_SYSTEM.command_subscriber.lock().await;
        command_subscriber.register(ListModMapsCommand);
        command_subscriber.register(ListModsCommand);
    }

    let _ = game_event_bus
        .subscribe(Box::new(EVENT_SYSTEM.command_subscriber.clone()))
        .await;
}

fn initialize_vote_commands(command_subscriber: &mut CommandSubscriber, broadcast_event_publisher: &'static EventPublisher<BroadcastMessage>, game_event_publisher: &'static EventPublisher<GameEvent>) {
    let mut state = VotingState::new();
    state.register(EndMapVote);
    state.register(MapVote);
    state.register(AddBotsVote);
    state.register(NoBotsVote);
    state.register(SpeedVote);
    state.register(ModVote);
    state.register(RestartServerVote::new(game_event_publisher));
    let shared_state: &'static SharedVotingState = Box::leak(Box::new(SharedVotingState::new(Mutex::new(state))));

    command_subscriber.register(YesCommand::new(shared_state, broadcast_event_publisher));
    command_subscriber.register(NoCommand::new(shared_state, broadcast_event_publisher));

    command_subscriber.register(VoteCommand::new(
        shared_state.clone(),
        broadcast_event_publisher
    ));
}
