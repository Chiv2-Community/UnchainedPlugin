//! Voting commands and the event-bus tick that closes expired polls.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use async_trait::async_trait;
use clap::Parser;
use tokio::sync::Mutex;
use unchained_plugin_proc_macros::game_command;
use crate::unchained::commands::{Command, CommandResult};
use crate::unchained::events::broadcast::BroadcastMessage;
use crate::unchained::events::bus::{EventPublisher, Subscriber};
use crate::unchained::events::models::{CommandRequest, GameEvent};
use crate::unchained::features::native_chat::send_ingame_message;
use crate::unchained::runtime_modifications::unchained_integration::game_thread::query_game_thread;
use super::{command::CommandSubscriber, votes::Vote};

struct ActiveVote {
    proposal: Vote,
    ballots: HashMap<String, bool>,
    end_time: Instant,
}

impl ActiveVote {
    fn finish(self, players: usize, broadcaster: &EventPublisher<BroadcastMessage>) -> Option<Vote> {
        let (min_turnout, min_yes) = self.proposal.thresholds();
        let total = self.ballots.len();
        let yes = self.ballots.values().filter(|&&vote| vote).count();
        let required = (players as f32 * min_turnout).floor() as usize;
        let ratio = yes as f32 / total.max(1) as f32;
        let failure = if total < required {
            Some(format!("Minimum vote threshold not met ({required} votes required, {total} total votes cast)"))
        } else if ratio < min_yes {
            Some(format!("Majority not reached ({:.1}% required, {:.1}% achieved)", min_yes * 100.0, ratio * 100.0))
        } else {
            None
        };
        let (outcome, color) = if failure.is_some() { ("FAILED", 0xFF0000) } else { ("SUCCEEDED", 0x00FF00) };
        let reason = failure.as_deref().unwrap_or("The action is now being executed.");
        broadcaster.publish(BroadcastMessage::new()
            .title(format!("{} {outcome}", self.proposal.description()))
            .content(format!("Result: {yes} Yes, {} No. {reason}", total - yes))
            .color(color));
        failure.is_none().then_some(self.proposal)
    }
}

#[derive(Clone)]
pub struct Voting {
    active: Arc<Mutex<Option<ActiveVote>>>,
    events: EventPublisher<GameEvent>,
    broadcaster: EventPublisher<BroadcastMessage>,
}

impl Voting {
    pub fn new(events: &EventPublisher<GameEvent>, broadcaster: &EventPublisher<BroadcastMessage>) -> Self {
        Self { active: Arc::default(), events: events.clone(), broadcaster: broadcaster.clone() }
    }

    pub fn register_commands(&self, commands: &CommandSubscriber) {
        commands.register::<_, VoteArgs>(self.clone());
        commands.register::<_, YesArgs>(self.clone());
        commands.register::<_, NoArgs>(self.clone());
        commands.register::<_, CancelVoteArgs>(self.clone());
    }

    async fn cast(&self, request: &CommandRequest, yes: bool) -> CommandResult {
        let voter = &request.actor.display_name;
        let mut active = self.active.lock().await;
        let vote = active.as_mut().ok_or("No active vote")?;
        vote.ballots.insert(voter.clone(), yes);
        self.broadcaster.publish(format!("{voter} voted {}", if yes { "YES" } else { "NO" }).into());
        Ok(())
    }

    async fn take_expired(&self) -> Option<ActiveVote> {
        self.active.lock().await.take_if(|vote| Instant::now() >= vote.end_time)
    }
}

#[async_trait]
impl Subscriber<GameEvent> for Voting {
    async fn on_tick(&mut self) {
        let Some(vote) = self.take_expired().await else { return };
        let events = self.events.clone();
        let broadcaster = self.broadcaster.clone();
        // Neither the native query nor the result display delay should stall the bus.
        tokio::spawn(async move {
            let players = query_game_thread(|| {
                let world = crate::globals().world().ok_or("No active world")?;
                let state = unsafe { (*world).game_state.as_ref() }.ok_or("No game state")?;
                Ok(state.get_human_player_count())
            }).await;
            let players = match players {
                Ok(players) => players,
                Err(reason) => {
                    broadcaster.publish(format!("Vote cancelled: {reason}").into());
                    return;
                }
            };
            if let Some(proposal) = vote.finish(players, &broadcaster) {
                tokio::time::sleep(Duration::from_secs(1)).await;
                proposal.execute(events).await;
            }
        });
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
        let name = args.vote_name.as_deref().unwrap_or("help").to_lowercase();
        if name == "help" {
            send_ingame_message(Vote::help(), None);
            return Ok(());
        }
        let mut active = self.active.lock().await;
        if active.is_some() {
            return Err("Cannot Start Vote: A vote is already in progress.".into());
        }
        let proposal = Vote::try_parse_from(["vote".into(), name].into_iter().chain(args.args))
            .map_err(|error| format!("Invalid arguments: {error}Type !vote help to see all options."))?;
        let message = BroadcastMessage::new()
            .title(format!("Vote for '{}' started by '{}'", command.raw_args, command.actor.display_name))
            .content(format!("Type !yes or !no in chat to vote. {}", proposal.description()))
            .color(0x00FF00);
        *active = Some(ActiveVote {
            proposal,
            ballots: HashMap::from([(command.actor.display_name.clone(), true)]),
            end_time: Instant::now() + Duration::from_secs(30),
        });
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
        self.active.lock().await.take().ok_or("No active vote")?;
        sinfo!("Vote cancelled by {}", command.actor.display_name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unchained::events::models::ActorIdentity;
    use crate::unchained::test_utils::{mock_actor, mock_command_request};
    use tokio::sync::mpsc::UnboundedReceiver;

    fn setup() -> (Voting, UnboundedReceiver<BroadcastMessage>) {
        let (broadcast, messages) = EventPublisher::channel();
        let (events, _) = EventPublisher::channel();
        (Voting::new(&events, &broadcast), messages)
    }

    async fn start(voting: &Voting, target: &str) -> CommandResult {
        let args = VoteArgs::try_parse_from(["vote", "MaP", target]).unwrap();
        let request = mock_command_request(mock_actor("Initiator"), "vote", vec!["MaP".into(), target.into()]);
        voting.execute(args, &request).await
    }

    #[tokio::test]
    async fn passing_vote_returns_only_the_original_action_once() {
        let (mut voting, mut messages) = setup();
        start(&voting, "Tournament Grounds").await.unwrap();
        assert!(start(&voting, "Other").await.unwrap_err().contains("already in progress"));
        voting.on_tick().await;
        let voter = mock_command_request(mock_actor("Player"), "no", vec![]);
        voting.execute(NoArgs {}, &voter).await.unwrap();
        voting.execute(YesArgs {}, &voter).await.unwrap();
        voting.active.lock().await.as_mut().unwrap().end_time = Instant::now();
        let expired = voting.take_expired().await.unwrap();
        assert!(matches!(expired.finish(2, &voting.broadcaster), Some(Vote::Map { map_name }) if map_name == "Tournament Grounds"));
        assert!(voting.take_expired().await.is_none());
        let mut result = messages.try_recv().unwrap();
        while let Ok(message) = messages.try_recv() { result = message; }
        assert!(result.to_plain_text().contains("2 Yes, 0 No"));
    }

    #[test_case::test_case(100, 1, 1, "Minimum vote threshold not met (30 votes required, 2 total votes cast)"; "below_minimum")]
    #[test_case::test_case(10, 2, 3, "Majority not reached (50.0% required, 40.0% achieved)"; "below_majority")]
    #[tokio::test]
    async fn expired_votes_report_failure(players: usize, yes: usize, no: usize, reason: &str) {
        let (voting, mut messages) = setup();
        start(&voting, "Target").await.unwrap();
        let mut vote = voting.active.lock().await.take().unwrap();
        vote.ballots = (0..yes + no).map(|i| (i.to_string(), i < yes)).collect();
        assert!(vote.finish(players, &voting.broadcaster).is_none());
        messages.try_recv().unwrap();
        assert!(messages.try_recv().unwrap().to_plain_text().contains(reason));
    }

    #[tokio::test]
    async fn chat_cancel_requires_server_authorization() {
        let (voting, _) = setup();
        let (publisher, _) = EventPublisher::channel();
        let mut commands = CommandSubscriber::new(&voting.broadcaster, &publisher);
        voting.register_commands(&commands);
        start(&voting, "Target").await.unwrap();
        let mut req = mock_command_request(mock_actor("Player"), "cancel", vec![]);
        commands.on_event(&GameEvent::CommandRequestEvent(req.clone())).await;
        assert!(voting.active.lock().await.is_some());
        req.actor.identity = ActorIdentity::AuthorizedRpcPlayer {
            player_id: 123,
            command_type: std::any::TypeId::of::<CancelVoteArgs>(),
        };
        commands.on_event(&GameEvent::CommandRequestEvent(req)).await;
        assert!(voting.active.lock().await.is_none());
    }

    #[tokio::test]
    async fn vote_help_lists_registered_options_and_invalid_votes_never_start() {
        let (voting, _) = setup();
        let help = Vote::help();
        assert!(help.contains("!vote map <map_name> - Change the server to a new map"), "{help}");
        let request = mock_command_request(mock_actor("Player"), "vote", vec![]);
        for (name, reason) in [("invalid", "!vote help"), ("map", "Invalid arguments")] {
            let args = VoteArgs { vote_name: Some(name.into()), args: vec![] };
            assert!(voting.execute(args, &request).await.unwrap_err().contains(reason));
            assert!(voting.active.lock().await.is_none());
        }
    }
}
