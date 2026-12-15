//! The voting system allows players to initiate and participate in server-wide polls.
//!
//! It works similarly to the command system, using a trait-based approach ([`VoteType`])
//! and type-erased handlers ([`ErasedVoteType`]).
//!
//! # Architecture
//!
//! - [`VoteType`]: The primary trait for defining a new vote's behavior (title, description, success logic).
//! - [`VotingState`]: Manages the currently active vote and registered vote types.
//! - [`VoteCommand`]: A command that allows users to start votes (e.g., `!vote <type>`).
//! - [`YesCommand`] / [`NoCommand`]: Commands for players to cast their votes.
//!
//! # Registration
//!
//! Vote types are registered to a `VoteCommand` instance, which is usually part of the
//! central [`CommandSubscriber`](crate::unchained::modules::command::CommandSubscriber).
//!
//! Multiple specific vote types (e.g., `EndMapVote`, `MapVote`, `KickVote`) are
//! implemented in the `src/modules/votes` directory.
//!
//! # Usage in Project
//!
//! The voting system is initialized in `src/features/events.rs` within `initalize_vote_commands`.
//! It relies on the [`BroadcastMessage`](crate::unchained::events::broadcast::BroadcastMessage) bus
//! to communicate vote status and results to players.
use std::any::Any;
use std::sync::Arc;
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use async_trait::async_trait;
use clap::Parser;
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::EventPublisher;

use crate::unchained::commands::{usage, Command};
use crate::unchained::events::models::CommandRequest;
use unchained_plugin_proc_macros::game_command;

/// Trait that defines a specific type of vote's behavior
pub trait VoteType<T: Parser + Send + Sync + Clone>: Send + Sync {
    fn title(&self) -> String;
    fn description(&self) -> String;
    fn vote_description(&self, args: T) -> String;
    fn min_yes_vote_ratio(&self) -> f32;
    fn min_votes_required_ratio(&self) -> f32;

    /// Checks if the vote can be started with the given arguments
    fn check_prerequisites(&self, _args: T) -> Result<(), String> { Ok(()) }
    
    fn on_success(&self, target_args: T);

    fn usage(&self) -> String {
        usage("!vote ", &T::command())
    }

    fn clone_box(&self) -> Box<dyn ErasedVoteType>;
}

pub trait ErasedVoteType: Send + Sync {
    fn title(&self) -> String;
    fn description(&self) -> String;
    fn usage(&self) -> String;
    fn min_yes_vote_ratio(&self) -> f32;
    fn min_votes_required_ratio(&self) -> f32;
    fn prepare(&self, args: &[String]) -> Result<(String, Box<dyn Any + Send>), String>;
    fn on_success(&self, target_args: Box<dyn Any + Send>);
    fn clone_box(&self) -> Box<dyn ErasedVoteType>;
}

pub struct VoteTypeHandler<T, V> {
    logic: V,
    _phantom: std::marker::PhantomData<T>,
}

impl<T, V> VoteTypeHandler<T, V>
where
    T: Parser + Send + Sync + Clone + 'static,
    V: VoteType<T> + 'static,
{
    pub fn new(logic: V) -> Self {
        Self {
            logic,
            _phantom: std::marker::PhantomData,
        }
    }
}

impl<T, V> ErasedVoteType for VoteTypeHandler<T, V>
where
    T: Parser + Send + Sync + Clone + 'static,
    V: VoteType<T> + 'static,
{
    fn title(&self) -> String { self.logic.title() }
    fn description(&self) -> String { self.logic.description() }
    fn usage(&self) -> String { self.logic.usage() }
    fn min_yes_vote_ratio(&self) -> f32 { self.logic.min_yes_vote_ratio() }
    fn min_votes_required_ratio(&self) -> f32 { self.logic.min_votes_required_ratio() }
    fn prepare(&self, args: &[String]) -> Result<(String, Box<dyn Any + Send>), String> {
        let cmd = T::command();
        let args = std::iter::once(cmd.get_name()).chain(args.iter().map(String::as_str));
        let parsed = T::try_parse_from(args).map_err(|error| format!("Invalid arguments: {error}"))?;
        self.logic.check_prerequisites(parsed.clone())?;
        Ok((self.logic.vote_description(parsed.clone()), Box::new(parsed)))
    }
    fn on_success(&self, target_args: Box<dyn Any + Send>) {
        if let Ok(args) = target_args.downcast::<T>() {
            self.logic.on_success(*args);
        }
    }
    fn clone_box(&self) -> Box<dyn ErasedVoteType> {
        self.logic.clone_box()
    }
}

/// Trait to provide the current number of human players for vote threshold calculation
pub trait PlayerCountProvider: Send + Sync {
    fn get_player_count(&self) -> usize;
}

/// Default provider that uses global world state
pub struct GlobalPlayerCountProvider;
impl PlayerCountProvider for GlobalPlayerCountProvider {
    fn get_player_count(&self) -> usize {
        get_human_player_count()
    }
}

impl Clone for Box<dyn ErasedVoteType> {
    fn clone(&self) -> Box<dyn ErasedVoteType> {
        self.clone_box()
    }
}

pub struct ActiveVote {
    pub logic: Box<dyn ErasedVoteType>,
    pub description: String,
    pub target_args: Box<dyn Any + Send>,
    pub yes_votes: HashSet<String>,
    pub no_votes: HashSet<String>,
    pub end_time: Instant,
}

pub struct VotingState {
    pub active_vote: Option<ActiveVote>,
    pub registry: BTreeMap<String, Box<dyn ErasedVoteType>>,
    pub player_count_provider: Box<dyn PlayerCountProvider>,
}

impl VotingState {
    pub fn new() -> Self {
        Self {
            active_vote: None,
            registry: BTreeMap::new(),
            player_count_provider: Box::new(GlobalPlayerCountProvider),
        }
    }

    pub fn register<T, V>(&mut self, logic: V)
    where
        T: Parser + Send + Sync + Clone + 'static,
        V: VoteType<T> + 'static,
    {
        let name = T::command().get_name().to_lowercase();
        self.registry.insert(name, Box::new(VoteTypeHandler::new(logic)));
    }

    pub fn unregister<T>(&mut self)
    where
        T: Parser,
    {
        self.unregister_by_name(T::command().get_name());
    }

    pub fn unregister_by_name(&mut self, name: &str) {
        self.registry.remove(&name.to_lowercase());
    }

    fn help(&self) -> String {
        let mut message = String::from("Available Votes:\n");
        for logic in self.registry.values() {
            message.push_str(&format!("{} - {}\n", logic.usage(), logic.description()));
        }
        message
    }
}

use crate::unchained::features::native_chat::send_ingame_message;

pub type SharedVotingState = Arc<Mutex<VotingState>>;

#[game_command(input(chat), name = "vote", about = "Start a new vote")]
#[derive(Parser, Debug)]
pub struct VoteArgs {
    /// The type of vote to start (e.g., map, kick)
    pub vote_name: Option<String>,
    /// Arguments for the specific vote type
    #[arg(trailing_var_arg = true)]
    pub args: Vec<String>,
}

pub struct VoteCommand {
    pub state: SharedVotingState,
    pub broadcaster: &'static EventPublisher<BroadcastMessage>,
}

impl VoteCommand {
    pub fn new(state: SharedVotingState, broadcaster: &'static EventPublisher<BroadcastMessage>) -> Self {
        Self { state, broadcaster }
    }

    pub async fn register<T, V>(&mut self, logic: V)
    where
        T: Parser + Send + Sync + Clone + 'static,
        V: VoteType<T> + 'static,
    {
        self.state.lock().await.register(logic);
    }

    pub async fn unregister<T>(&mut self)
    where
        T: Parser,
    {
        self.state.lock().await.unregister::<T>();
    }

    pub async fn unregister_by_name(&mut self, name: &str) {
        self.state.lock().await.unregister_by_name(name);
    }
}

#[async_trait]
impl Command<VoteArgs> for VoteCommand {
    const GROUP: &'static str = "Voting";

    async fn execute(&self, args: VoteArgs, command: &CommandRequest) -> Result<(), String> {
        let mut state = self.state.lock().await;

        let vote_name = args.vote_name.as_deref().unwrap_or("help").to_lowercase();
        if vote_name == "help" {
            send_ingame_message(state.help(), None);
            return Ok(());
        }

        if state.active_vote.is_some() {
            return Err("Cannot Start Vote: A vote is already in progress.".into());
        }

        let logic = state.registry.get(&vote_name).ok_or_else(|| {
            format!("Cannot Start Vote. Unknown vote type: {vote_name}. Type !vote help to see all options.")
        })?;
        let (description, target_args) = logic.prepare(&args.args).map_err(|e| format!("Cannot Start Vote. Error: {e}"))?;
        let message = BroadcastMessage::new()
            .title(format!("Vote for '{}' started by '{}'", command.raw_args, command.actor.display_name))
            .content(format!("Type !yes or !no in chat to vote. {description}"))
            .color(0x00FF00);
        state.active_vote = Some(ActiveVote {
            logic: logic.clone(),
            description,
            target_args,
            yes_votes: HashSet::from([command.actor.display_name.clone()]),
            no_votes: HashSet::new(),
            end_time: Instant::now() + Duration::from_secs(30),
        });
        self.broadcaster.publish(message);
        Ok(())
    }

    async fn on_tick(&self) {
        let mut state = self.state.lock().await;
        let mut vote_finished = false;
        let mut success = false;
        let mut failure_reason = String::new();

        if let Some(ref active) = state.active_vote {
            if Instant::now() >= active.end_time {
                vote_finished = true;
                let yes_count = active.yes_votes.len();
                let no_count = active.no_votes.len();
                let total_votes = yes_count + no_count;
                
                let player_count = state.player_count_provider.get_player_count();
                let required_votes = (player_count as f32 * active.logic.min_votes_required_ratio()).floor() as usize;

                if total_votes >= required_votes {
                    let ratio = yes_count as f32 / total_votes as f32;
                    if ratio >= active.logic.min_yes_vote_ratio() {
                        success = true;
                    } else {
                        failure_reason = format!("Majority not reached ({:.1}% required, {:.1}% achieved)", active.logic.min_yes_vote_ratio() * 100.0, ratio * 100.0);
                    }
                } else {
                    failure_reason = format!("Minimum vote threshold not met ({} votes required, {} total votes cast)", required_votes, total_votes);
                }
            }
        }

        if vote_finished {
            let active = state.active_vote.take().unwrap();
            if success {
                let message = BroadcastMessage::new()
                    .title(format!("{} SUCCEEDED", active.description))
                    .content(format!("Result: {} Yes, {} No. The action is now being executed.", active.yes_votes.len(), active.no_votes.len()))
                    .color(0x00FF00);
                self.broadcaster.publish(message);

                // Let players read the announcement without holding the event bus lock.
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    active.logic.on_success(active.target_args);
                });
            } else {
                let message = BroadcastMessage::new()
                    .title(format!("{} FAILED", active.description))
                    .content(format!("Result: {} Yes, {} No. {}", active.yes_votes.len(), active.no_votes.len(), failure_reason))
                    .color(0xFF0000);
                self.broadcaster.publish(message);
            }
        }
    }
}

#[game_command(input(chat), name = "yes", about = "Vote YES on the active poll")]
#[derive(Parser, Debug)]
pub struct YesArgs {}

pub struct YesCommand {
    pub state: SharedVotingState,
    pub broadcaster: &'static EventPublisher<BroadcastMessage>,
}

impl YesCommand {
    pub fn new(state: SharedVotingState, broadcaster: &'static EventPublisher<BroadcastMessage>) -> Self {
        Self { state, broadcaster }
    }
}

#[async_trait]
impl Command<YesArgs> for YesCommand {
    const GROUP: &'static str = "Voting";

    async fn execute(&self, _args: YesArgs, command: &CommandRequest) -> Result<(), String> {
        let mut state = self.state.lock().await;
        if let Some(ref mut active) = state.active_vote {
            let voter = command.actor.display_name.clone();
            active.no_votes.remove(&voter);
            active.yes_votes.insert(voter);

            self.broadcaster.publish(format!("{} voted YES", command.actor.display_name).into());
            Ok(())
        } else {
            Err("No active vote".into())
        }
    }
}

#[game_command(input(chat), name = "no", about = "Vote NO on the active poll")]
#[derive(Parser, Debug)]
pub struct NoArgs {}

pub struct NoCommand {
    pub state: SharedVotingState,
    pub broadcaster: &'static EventPublisher<BroadcastMessage>,
}

impl NoCommand {
    pub fn new(state: SharedVotingState, broadcaster: &'static EventPublisher<BroadcastMessage>) -> Self {
        Self { state, broadcaster }
    }
}

#[async_trait]
impl Command<NoArgs> for NoCommand {
    const GROUP: &'static str = "Voting";

    async fn execute(&self, _args: NoArgs, command: &CommandRequest) -> Result<(), String> {
        let mut state = self.state.lock().await;
        if let Some(ref mut active) = state.active_vote {
            let voter = command.actor.display_name.clone();
            active.yes_votes.remove(&voter);
            active.no_votes.insert(voter);
            self.broadcaster.publish(format!("{} voted NO", command.actor.display_name).into());
            Ok(())
        } else {
            Err("No active vote".into())
        }
    }
}

#[game_command(input(any), role = "moderator", name = "cancel", about = "Cancel the current active vote")]
#[derive(Parser, Debug)]
pub struct CancelVoteArgs {}

pub struct CancelVoteCommand {
    pub state: SharedVotingState,
}

#[async_trait]
impl Command<CancelVoteArgs> for CancelVoteCommand {
    const GROUP: &'static str = "Voting";

    async fn execute(&self, _args: CancelVoteArgs, command: &CommandRequest) -> Result<(), String> {
        self.state.lock().await.active_vote.take().ok_or("No active vote")?;
        sinfo!("Vote cancelled by {}", command.actor.display_name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::events::bus::Subscriber;
    use crate::unchained::events::models::{CommandActor, ActorIdentity, CommandSource, GameEvent};
    use crate::unchained::test_utils::{mock_actor, mock_broadcaster, mock_game_event_publisher};
    use crate::unchained::modules::command::CommandSubscriber;

    #[derive(Parser, Clone, Debug, PartialEq)]
    #[command(name = "mockvote", about = "Mock description")]
    struct MockVoteArgs {
        #[arg(default_value = "default")]
        pub target: String,
    }

    #[derive(Clone)]
    struct MockVote;
    impl VoteType<MockVoteArgs> for MockVote {
        fn title(&self) -> String { "Mock Vote".into() }
        fn description(&self) -> String { "Mock description".into() }
        fn vote_description(&self, args: MockVoteArgs) -> String { format!("Mock: {}", args.target) }
        fn min_yes_vote_ratio(&self) -> f32 { 0.5 }
        fn min_votes_required_ratio(&self) -> f32 { 0.33 }
        fn on_success(&self, _args: MockVoteArgs) {}
        fn clone_box(&self) -> Box<dyn ErasedVoteType> { Box::new(VoteTypeHandler::new(self.clone())) }
    }

    struct MockPlayerCountProvider(usize);
    impl PlayerCountProvider for MockPlayerCountProvider {
        fn get_player_count(&self) -> usize { self.0 }
    }

    fn mock_game_command(actor: CommandActor, args: Vec<String>) -> CommandRequest {
        CommandRequest {
            name: "test".to_string(),
            args: args.clone(),
            raw_args: args.join(" "),
            actor,
            source: CommandSource::GameChat,
        }
    }

    #[test_case::test_case(100, 1, 1, "Minimum vote threshold not met (33 votes required, 2 total votes cast)"; "below_minimum")]
    #[test_case::test_case(10, 2, 3, "Majority not reached (50.0% required, 40.0% achieved)"; "below_majority")]
    #[tokio::test]
    async fn expired_votes_report_failure_and_clear_state(players: usize, yes: usize, no: usize, reason: &str) {
        let mut initial = VotingState::new();
        initial.player_count_provider = Box::new(MockPlayerCountProvider(players));
        initial.active_vote = Some(ActiveVote {
            logic: Box::new(VoteTypeHandler::new(MockVote)),
            description: "Mock: TestTarget".into(),
            target_args: Box::new(MockVoteArgs { target: "TestTarget".into() }),
            yes_votes: (0..yes).map(|i| format!("Y{i}")).collect(),
            no_votes: (0..no).map(|i| format!("N{i}")).collect(),
            end_time: Instant::now() - Duration::from_secs(1),
        });
        let state = Arc::new(Mutex::new(initial));
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let cmd = VoteCommand {
            state: state.clone(), broadcaster: Box::leak(Box::new(EventPublisher::new(sender))),
        };
        cmd.on_tick().await;
        assert!(state.lock().await.active_vote.is_none());
        let message = receiver.try_recv().unwrap();
        assert!(message.content_ref().unwrap().to_plain_text().contains(reason));
        assert!(receiver.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn passing_vote_releases_the_bus_before_the_announcement_delay() {
        let mut initial = VotingState::new();
        initial.player_count_provider = Box::new(MockPlayerCountProvider(1));
        initial.register(MockVote);
        let state = Arc::new(Mutex::new(initial));
        let (broadcaster, _) = mock_broadcaster();
        let cmd = VoteCommand::new(state.clone(), broadcaster);
        let request = mock_game_command(mock_actor("Player"), vec![]);
        cmd.execute(VoteArgs { vote_name: Some("mockvote".into()), args: vec![] }, &request).await.unwrap();
        state.lock().await.active_vote.as_mut().unwrap().end_time = Instant::now();
        tokio::time::timeout(Duration::from_millis(100), cmd.on_tick()).await.unwrap();
        assert!(state.lock().await.active_vote.is_none());
    }

    #[tokio::test]
    async fn test_vote_command_starts_vote() {
        let mut state_init = VotingState::new();
        state_init.register(MockVote);
        let state = Arc::new(Mutex::new(state_init));
        let (broadcaster, _messages) = mock_broadcaster();
        let cmd = VoteCommand { state: state.clone(), broadcaster };
        
        let actor = mock_actor("Initiator");
        let game_cmd = mock_game_command(actor, vec!["TournamentGrounds".into()]);
        let args = VoteArgs { vote_name: Some("mockvote".into()), args: vec!["TournamentGrounds".into()] };

        cmd.execute(args, &game_cmd).await.unwrap();

        let state_lock = state.lock().await;
        assert!(state_lock.active_vote.is_some());
        let active = state_lock.active_vote.as_ref().unwrap();
        
        let target_args = active.target_args.downcast_ref::<MockVoteArgs>().unwrap();
        assert_eq!(target_args.target, "TournamentGrounds");
        assert_eq!(active.description, "Mock: TournamentGrounds");
        
        assert_eq!(active.yes_votes.len(), 1);
        assert!(active.yes_votes.contains("Initiator"));
    }

    #[tokio::test]
    async fn test_yes_no_commands() {
        let mut state_init = VotingState::new();
        state_init.register(MockVote);
        let state = Arc::new(Mutex::new(state_init));
        
        // Setup active vote
        {
            let mut s = state.lock().await;
            s.active_vote = Some(ActiveVote {
                logic: Box::new(VoteTypeHandler::new(MockVote)),
                description: "Mock: TestTarget".into(),
                target_args: Box::new(MockVoteArgs { target: "TestTarget".into() }),
                yes_votes: HashSet::new(),
                no_votes: HashSet::new(),
                end_time: Instant::now() + Duration::from_secs(60),
            });
        }

        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let publisher: &'static EventPublisher<BroadcastMessage> = Box::leak(Box::new(EventPublisher::new(tx)));
        let yes_cmd = YesCommand::new(state.clone(), publisher);
        let no_cmd = NoCommand::new(state.clone(), publisher);

        let voter1 = mock_actor("Voter1");
        let voter2 = mock_actor("Voter2");

        yes_cmd.execute(YesArgs {}, &mock_game_command(voter1.clone(), vec![])).await.unwrap();
        no_cmd.execute(NoArgs {}, &mock_game_command(voter2.clone(), vec![])).await.unwrap();

        {
            let s = state.lock().await;
            let active = s.active_vote.as_ref().unwrap();
            assert!(active.yes_votes.contains("Voter1"));
            assert!(active.no_votes.contains("Voter2"));
        }

        // Change vote: Voter2 changes to YES
        yes_cmd.execute(YesArgs {}, &mock_game_command(voter2, vec![])).await.unwrap();
        {
            let s = state.lock().await;
            let active = s.active_vote.as_ref().unwrap();
            assert!(active.yes_votes.contains("Voter2"));
            assert!(!active.no_votes.contains("Voter2"));
        }
    }

    #[tokio::test]
    async fn chat_cancel_requires_server_authorization() {
        let (broadcaster, _messages) = mock_broadcaster();
        let (game_event_pub, _events) = mock_game_event_publisher();
        let mut subscriber = CommandSubscriber::new(broadcaster, game_event_pub);

        let mut state_init = VotingState::new();
        state_init.register(MockVote);
        let state = Arc::new(Mutex::new(state_init));
        
        subscriber.register::<CancelVoteCommand, CancelVoteArgs>(CancelVoteCommand { state: state.clone() });

        // Setup active vote
        {
            let mut s = state.lock().await;
            s.active_vote = Some(ActiveVote {
                logic: Box::new(VoteTypeHandler::new(MockVote)),
                description: "Mock: TestTarget".into(),
                target_args: Box::new(MockVoteArgs { target: "TestTarget".into() }),
                yes_votes: HashSet::new(),
                no_votes: HashSet::new(),
                end_time: Instant::now() + Duration::from_secs(60),
            });
        }

        let mut req = mock_game_command(mock_actor("Player"), vec![]);
        req.name = "cancel".into();
        subscriber.on_event(&GameEvent::CommandRequestEvent(req.clone())).await;
        assert!(state.lock().await.active_vote.is_some());

        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer {
            player_id: 123,
            command_type: std::any::TypeId::of::<CancelVoteArgs>(),
        };
        subscriber.on_event(&GameEvent::CommandRequestEvent(req)).await;
        assert!(state.lock().await.active_vote.is_none());
    }

    #[tokio::test]
    async fn test_duplicate_vote_fails() {
        let mut state_init = VotingState::new();
        state_init.register(MockVote);
        let state = Arc::new(Mutex::new(state_init));
        let (broadcaster, _messages) = mock_broadcaster();
        let cmd = VoteCommand { state: state.clone(), broadcaster };

        // Start first vote
        let actor1 = mock_actor("User1");
        let game_cmd1 = mock_game_command(actor1, vec!["Target1".into()]);
        cmd.execute(VoteArgs { vote_name: Some("mockvote".into()), args: vec!["Target1".into()] }, &game_cmd1).await.unwrap();

        // Try start second vote
        let actor2 = mock_actor("User2");
        let game_cmd2 = mock_game_command(actor2, vec!["Target2".into()]);
        let error = cmd.execute(VoteArgs { vote_name: Some("mockvote".into()), args: vec!["Target2".into()] }, &game_cmd2).await.unwrap_err();
        assert!(error.contains("already in progress"));

        let state_lock = state.lock().await;
        let active = state_lock.active_vote.as_ref().unwrap();
        let target_args = active.target_args.downcast_ref::<MockVoteArgs>().unwrap();
        assert_eq!(target_args.target, "Target1"); // Still Target1
    }

    #[test]
    fn vote_help_lists_registered_votes() {
        let mut state = VotingState::new();
        state.register(MockVote);
        assert!(state.help().contains("!vote mockvote <target> - Mock description"));
        state.unregister::<MockVoteArgs>();
        assert!(!state.help().contains("mockvote"));
    }

    #[tokio::test]
    async fn test_vote_unknown_type_suggests_help() {
        let mut state_init = VotingState::new();
        state_init.register(MockVote);
        let state = Arc::new(Mutex::new(state_init));
        let (broadcaster, _messages) = mock_broadcaster();
        let cmd = VoteCommand { state: state.clone(), broadcaster };

        let actor = mock_actor("User1");
        let game_cmd = mock_game_command(actor, vec!["invalid".into()]);

        let error = cmd.execute(VoteArgs { vote_name: Some("invalid".into()), args: vec![] }, &game_cmd).await.unwrap_err();
        assert!(error.contains("!vote help"));
    }
}

fn get_human_player_count() -> usize {
    let world_ptr = match crate::globals().world() {
        Some(ptr) => ptr,
        None => {
            swarn!("globals.world was None; returning 0 and skipping player count scan");
            return 0;
        }
    };

    let world = unsafe {
        match world_ptr.as_ref() {
            Some(w) => w,
            None => return 0,
        }
    };

    let game_state = unsafe {
        match world.game_state.as_ref() {
            Some(gs) => gs,
            None => return 0,
        }
    };

    game_state.get_human_player_count()
}
