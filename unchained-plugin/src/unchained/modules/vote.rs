//! Voting commands and the event-bus tick that closes expired polls.
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};
use async_trait::async_trait;
use clap::Parser;
use tokio::sync::Mutex;
use unchained_plugin_proc_macros::game_command;
use crate::unchained::commands::{usage, Command, CommandResult};
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::events::models::{CommandRequest, GameEvent};
use crate::unchained::features::native_chat::send_ingame_message;
use crate::unchained::modules::command::CommandSubscriber;

pub trait VoteType<T>: Send + Sync + Clone + 'static {
    fn description(&self) -> String;
    fn vote_description(&self, args: &T) -> String;
    fn min_yes_vote_ratio(&self) -> f32;
    fn min_votes_required_ratio(&self) -> f32;
    fn check_prerequisites(&self, _args: &T) -> CommandResult { Ok(()) }
    fn on_success(&self, args: T);
}

struct VoteOption {
    help: String,
    prepare: Box<dyn Fn(&[String]) -> Result<ActiveVote, String> + Send + Sync>,
}

struct ActiveVote {
    description: String,
    min_turnout: f32,
    min_yes: f32,
    ballots: HashMap<String, bool>,
    end_time: Instant,
    on_success: Box<dyn FnOnce() + Send>,
}

impl ActiveVote {
    fn finish(self, players: usize, broadcaster: &EventPublisher<BroadcastMessage>) {
        let total = self.ballots.len();
        let yes = self.ballots.values().filter(|&&vote| vote).count();
        let required = (players as f32 * self.min_turnout).floor() as usize;
        let ratio = yes as f32 / total.max(1) as f32;
        let failure = if total < required {
            Some(format!("Minimum vote threshold not met ({required} votes required, {total} total votes cast)"))
        } else if ratio < self.min_yes {
            Some(format!("Majority not reached ({:.1}% required, {:.1}% achieved)", self.min_yes * 100.0, ratio * 100.0))
        } else {
            None
        };
        let (outcome, color) = if failure.is_some() { ("FAILED", 0xFF0000) } else { ("SUCCEEDED", 0x00FF00) };
        let reason = failure.as_deref().unwrap_or("The action is now being executed.");
        broadcaster.publish(BroadcastMessage::new()
            .title(format!("{} {outcome}", self.description))
            .content(format!("Result: {yes} Yes, {} No. {reason}", total - yes))
            .color(color));
        if failure.is_none() {
            // Allow time to read the result without blocking the event bus.
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(1)).await;
                (self.on_success)();
            });
        }
    }
}

#[derive(Default)]
pub struct VotingState {
    options: BTreeMap<String, VoteOption>,
    active: Option<ActiveVote>,
}

impl VotingState {
    pub fn register<T: Parser + Send + 'static>(&mut self, logic: impl VoteType<T>) {
        let cmd = T::command();
        let name = cmd.get_name().to_lowercase();
        self.options.insert(name.clone(), VoteOption {
            help: format!("{} - {}", usage("!vote ", &cmd), logic.description()),
            prepare: Box::new(move |args| {
                let args = T::try_parse_from(std::iter::once(&name).chain(args))
                    .map_err(|error| format!("Invalid arguments: {error}"))?;
                logic.check_prerequisites(&args)?;
                let logic = logic.clone();
                Ok(ActiveVote {
                    description: logic.vote_description(&args),
                    min_turnout: logic.min_votes_required_ratio(),
                    min_yes: logic.min_yes_vote_ratio(),
                    ballots: HashMap::new(),
                    end_time: Instant::now() + Duration::from_secs(30),
                    on_success: Box::new(move || logic.on_success(args)),
                })
            }),
        });
    }

    fn help(&self) -> String {
        let mut message = String::from("Available Votes:\n");
        for option in self.options.values() {
            message.push_str(&option.help);
            message.push('\n');
        }
        message
    }
}

#[derive(Clone)]
pub struct Voting {
    state: Arc<Mutex<VotingState>>,
    broadcaster: EventPublisher<BroadcastMessage>,
}

impl Voting {
    pub fn new(state: VotingState, broadcaster: &EventPublisher<BroadcastMessage>) -> Self {
        Self { state: Arc::new(Mutex::new(state)), broadcaster: broadcaster.clone() }
    }

    pub fn register_commands(&self, commands: &CommandSubscriber) {
        commands.register::<_, VoteArgs>(self.clone());
        commands.register::<_, YesArgs>(self.clone());
        commands.register::<_, NoArgs>(self.clone());
        commands.register::<_, CancelVoteArgs>(self.clone());
    }

    async fn cast(&self, request: &CommandRequest, yes: bool) -> CommandResult {
        let voter = &request.actor.display_name;
        let mut state = self.state.lock().await;
        let vote = state.active.as_mut().ok_or("No active vote")?;
        vote.ballots.insert(voter.clone(), yes);
        self.broadcaster.publish(format!("{voter} voted {}", if yes { "YES" } else { "NO" }).into());
        Ok(())
    }

    async fn close_expired(&self, player_count: fn() -> usize) {
        let expired = self.state.lock().await.active.take_if(|vote| Instant::now() >= vote.end_time);
        if let Some(vote) = expired {
            vote.finish(player_count(), &self.broadcaster);
        }
    }
}

#[async_trait]
impl Subscriber<GameEvent> for Voting {
    fn identifier(&self) -> &'static str { "Voting" }

    async fn on_event(&mut self, _: &GameEvent) {}

    async fn on_tick(&mut self) {
        self.close_expired(get_human_player_count).await;
    }
}

#[game_command(input(chat), name = "vote", about = "Start a new vote")]
#[derive(Parser, Debug)]
pub struct VoteArgs {
    pub vote_name: Option<String>,
    #[arg(trailing_var_arg = true)]
    pub args: Vec<String>,
}

#[async_trait]
impl Command<VoteArgs> for Voting {
    const GROUP: &'static str = "Voting";

    async fn execute(&self, args: VoteArgs, command: &CommandRequest) -> CommandResult {
        let mut state = self.state.lock().await;
        let name = args.vote_name.as_deref().unwrap_or("help").to_lowercase();
        if name == "help" {
            send_ingame_message(state.help(), None);
            return Ok(());
        }
        if state.active.is_some() {
            return Err("Cannot Start Vote: A vote is already in progress.".into());
        }
        let option = state.options.get(&name).ok_or_else(|| {
            format!("Cannot Start Vote. Unknown vote type: {name}. Type !vote help to see all options.")
        })?;
        let mut vote = (option.prepare)(&args.args).map_err(|e| format!("Cannot Start Vote. Error: {e}"))?;
        vote.ballots.insert(command.actor.display_name.clone(), true);
        let message = BroadcastMessage::new()
            .title(format!("Vote for '{}' started by '{}'", command.raw_args, command.actor.display_name))
            .content(format!("Type !yes or !no in chat to vote. {}", vote.description))
            .color(0x00FF00);
        state.active = Some(vote);
        self.broadcaster.publish(message);
        Ok(())
    }
}

#[game_command(input(chat), name = "yes", about = "Vote YES on the active poll")]
#[derive(Parser, Debug)]
pub struct YesArgs {}

#[async_trait]
impl Command<YesArgs> for Voting {
    const GROUP: &'static str = "Voting";

    async fn execute(&self, _: YesArgs, command: &CommandRequest) -> CommandResult {
        self.cast(command, true).await
    }
}

#[game_command(input(chat), name = "no", about = "Vote NO on the active poll")]
#[derive(Parser, Debug)]
pub struct NoArgs {}

#[async_trait]
impl Command<NoArgs> for Voting {
    const GROUP: &'static str = "Voting";

    async fn execute(&self, _: NoArgs, command: &CommandRequest) -> CommandResult {
        self.cast(command, false).await
    }
}

#[game_command(input(any), role = "moderator", name = "cancel", about = "Cancel the current active vote")]
#[derive(Parser, Debug)]
pub struct CancelVoteArgs {}

#[async_trait]
impl Command<CancelVoteArgs> for Voting {
    const GROUP: &'static str = "Voting";

    async fn execute(&self, _: CancelVoteArgs, command: &CommandRequest) -> CommandResult {
        self.state.lock().await.active.take().ok_or("No active vote")?;
        sinfo!("Vote cancelled by {}", command.actor.display_name);
        Ok(())
    }
}

fn get_human_player_count() -> usize {
    let Some(world) = crate::globals().world() else {
        swarn!("globals.world was None; returning 0 and skipping player count scan");
        return 0;
    };
    unsafe { world.as_ref().and_then(|w| w.game_state.as_ref()) }
        .map_or(0, |state| state.get_human_player_count())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::events::models::ActorIdentity;
    use crate::unchained::test_utils::{mock_actor, mock_command_request, mock_game_event_publisher};
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

    #[derive(Parser)]
    #[command(name = "mockvote")]
    struct MockArgs {
        target: String,
    }

    #[derive(Clone)]
    struct MockVote(UnboundedSender<String>);

    impl VoteType<MockArgs> for MockVote {
        fn description(&self) -> String { "Mock description".into() }
        fn vote_description(&self, args: &MockArgs) -> String { format!("Mock: {}", args.target) }
        fn min_yes_vote_ratio(&self) -> f32 { 0.5 }
        fn min_votes_required_ratio(&self) -> f32 { 0.33 }
        fn on_success(&self, args: MockArgs) { self.0.send(args.target).unwrap(); }
    }

    fn setup() -> (Voting, UnboundedReceiver<BroadcastMessage>, UnboundedReceiver<String>) {
        let (tx, messages) = unbounded_channel();
        let (done, actions) = unbounded_channel();
        let mut state = VotingState::default();
        state.register(MockVote(done));
        (Voting::new(state, &EventPublisher::new(tx)), messages, actions)
    }

    async fn start(voting: &Voting, target: &str) -> CommandResult {
        let args = VoteArgs { vote_name: Some("mockvote".into()), args: vec![target.into()] };
        let request = mock_command_request(mock_actor("Initiator"), "vote", vec!["mockvote".into(), target.into()]);
        voting.execute(args, &request).await
    }

    #[tokio::test(start_paused = true)]
    async fn passing_vote_delays_only_the_original_action() {
        let (mut voting, mut messages, mut actions) = setup();
        start(&voting, "Tournament Grounds").await.unwrap();
        assert!(start(&voting, "Other").await.unwrap_err().contains("already in progress"));
        voting.on_tick().await;
        let voter = mock_command_request(mock_actor("Player"), "no", vec![]);
        voting.execute(NoArgs {}, &voter).await.unwrap();
        voting.execute(YesArgs {}, &voter).await.unwrap();
        voting.state.lock().await.active.as_mut().unwrap().end_time = Instant::now();
        voting.close_expired(|| 2).await;
        assert!(voting.state.lock().await.active.is_none());
        assert!(actions.try_recv().is_err());
        let mut result = messages.try_recv().unwrap();
        while let Ok(message) = messages.try_recv() { result = message; }
        assert!(result.content_ref().unwrap().to_plain_text().contains("2 Yes, 0 No"));
        assert_eq!(actions.recv().await.as_deref(), Some("Tournament Grounds"));
    }

    #[test_case::test_case(100, 1, 1, "Minimum vote threshold not met (33 votes required, 2 total votes cast)"; "below_minimum")]
    #[test_case::test_case(10, 2, 3, "Majority not reached (50.0% required, 40.0% achieved)"; "below_majority")]
    #[tokio::test]
    async fn expired_votes_report_failure(players: usize, yes: usize, no: usize, reason: &str) {
        let (voting, mut messages, mut actions) = setup();
        start(&voting, "Target").await.unwrap();
        let mut vote = voting.state.lock().await.active.take().unwrap();
        vote.ballots = (0..yes + no).map(|i| (i.to_string(), i < yes)).collect();
        vote.finish(players, &voting.broadcaster);
        drop(voting);
        messages.try_recv().unwrap();
        assert!(messages.try_recv().unwrap().content_ref().unwrap().to_plain_text().contains(reason));
        assert!(actions.recv().await.is_none());
    }

    #[tokio::test]
    async fn chat_cancel_requires_server_authorization() {
        let (voting, _, _) = setup();
        let (publisher, _) = mock_game_event_publisher();
        let mut commands = CommandSubscriber::new(&voting.broadcaster, publisher);
        voting.register_commands(&commands);
        start(&voting, "Target").await.unwrap();
        let mut req = mock_command_request(mock_actor("Player"), "cancel", vec![]);
        commands.on_event(&GameEvent::CommandRequestEvent(req.clone())).await;
        assert!(voting.state.lock().await.active.is_some());
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer {
            player_id: 123,
            command_type: std::any::TypeId::of::<CancelVoteArgs>(),
        };
        commands.on_event(&GameEvent::CommandRequestEvent(req)).await;
        assert!(voting.state.lock().await.active.is_none());
    }

    #[tokio::test]
    async fn vote_help_lists_registered_options_and_invalid_votes_never_start() {
        let (voting, _, _) = setup();
        assert!(voting.state.lock().await.help().contains("!vote mockvote <target> - Mock description"));
        let request = mock_command_request(mock_actor("Player"), "vote", vec![]);
        for (name, reason) in [("invalid", "!vote help"), ("mockvote", "Invalid arguments")] {
            let args = VoteArgs { vote_name: Some(name.into()), args: vec![] };
            assert!(voting.execute(args, &request).await.unwrap_err().contains(reason));
            assert!(voting.state.lock().await.active.is_none());
        }
    }
}
