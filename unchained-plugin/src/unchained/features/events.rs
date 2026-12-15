use std::sync::{Arc, LazyLock};
use std::time::Duration;
use crate::unchained::events::models::GameEvent;
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventBus, EventPublisher};
use crate::unchained::modules::vote::{Voting, VotingState};
use crate::unchained::modules::votes::votemap::MapVote;
use crate::unchained::modules::votes::votebots::{AddBotsVote, NoBotsVote};
use crate::unchained::events::broadcast_message::console::ConsoleChatBroadcastSubscriber;
use crate::unchained::events::broadcast_message::game_chat::InGameChatBroadcastSubscriber;
use crate::unchained::modules::command::CommandSubscriber;
use crate::unchained::modules::chat::ChatRelaySubscriber;
use crate::unchained::modules::killstreak::KillstreakSubscriber;
use crate::unchained::modules::event_broadcast::EventBroadcastSubscriber;
use crate::unchained::modules::stats::StatsTrackerSubscriber;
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
    pub game_event_bus: Arc<EventBus<GameEvent>>,
    pub game_event_publisher: EventPublisher<GameEvent>,

    pub message_broadcast_event_bus: Arc<EventBus<BroadcastMessage>>,
    pub message_broadcast_event_publisher: EventPublisher<BroadcastMessage>,

    pub command_subscriber: CommandSubscriber,
}

pub static EVENT_SYSTEM: LazyLock<UnchainedEventSystem> = LazyLock::new(init_event_system);

pub fn init_event_system() -> UnchainedEventSystem {
    // Clients never run initialize_subscribers. Install chat logging before the bus starts.
    let game_event_bus = Arc::new(EventBus::with_subscriber(ChatRelaySubscriber));
    let message_broadcast_event_bus = Arc::new(EventBus::new());
    let game_event_publisher = game_event_bus.start(Some(Duration::from_millis(100)));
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
    let voting = initialize_vote_commands(commands, broadcast, &EVENT_SYSTEM.game_event_publisher);
    let stats = StatsTrackerSubscriber::new("stats.json", broadcast);
    stats.register_commands(commands);
    commands.register(CmdCommand);
    #[cfg(feature = "server_registration")]
    if !crate::cli_args().no_validate_players {
        commands.register(crate::unchained::modules::refresh_auth_keys::RefreshAuthKeys);
    }
    commands.register(SayCommand::new(broadcast));
    commands.register(DumpModsCommand);
    commands.register(GameInfoCommand);

    messages.subscribe(ConsoleChatBroadcastSubscriber {}).await;
    messages.subscribe(InGameChatBroadcastSubscriber).await;
    game.subscribe(voting).await;
    game.subscribe(KillstreakSubscriber::new(broadcast)).await;
    game.subscribe(EventBroadcastSubscriber::new(broadcast)).await;
    game.subscribe(stats).await;
    game.subscribe(DuelManagerSubscriber::new(broadcast)).await;
    initialize_console_commands().await;
}

/// Both instances expose diagnostics. Only start reading stdin once requests
/// can reach the subscriber, including any server-only handlers.
pub(crate) async fn initialize_console_commands() {
    let subscriber = EVENT_SYSTEM.command_subscriber.clone();
    subscriber.register(ListModMapsCommand);
    subscriber.register(ListModsCommand);
    if !EVENT_SYSTEM.game_event_bus.subscribe(subscriber).await {
        return;
    }
    #[cfg(feature = "cli_commands")]
    std::thread::spawn(|| super::console_input::ConsoleInput::Stdin.read_lines(std::io::stdin().lock()));
    #[cfg(feature = "rcon_commands")]
    if let Some(port) = crate::cli_args().rcon_port {
        std::thread::spawn(move || super::rcon::listen(port));
    }
}

fn initialize_vote_commands(commands: &CommandSubscriber, broadcast: &EventPublisher<BroadcastMessage>, game_event_publisher: &EventPublisher<GameEvent>) -> Voting {
    let mut state = VotingState::default();
    state.register(EndMapVote);
    state.register(MapVote);
    state.register(AddBotsVote);
    state.register(NoBotsVote);
    state.register(SpeedVote);
    state.register(ModVote);
    state.register(RestartServerVote::new(game_event_publisher));
    let voting = Voting::new(state, broadcast);
    voting.register_commands(commands);
    voting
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
        initialize_vote_commands(&commands, &broadcast, &publisher);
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
