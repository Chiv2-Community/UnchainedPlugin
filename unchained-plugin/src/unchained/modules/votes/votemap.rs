use crate::unchained::commands::queue_native_command;
use crate::unchained::modules::vote::VoteType;
use clap::Parser;

#[derive(Parser, Clone, Debug)]
#[command(name = "map")]
pub struct MapVoteArgs {
    pub map_name: String,
}

#[derive(Clone)]
pub struct MapVote;
impl VoteType<MapVoteArgs> for MapVote {
    fn description(&self) -> String { "Vote to change the server to a new map.".into() }
    fn vote_description(&self, args: &MapVoteArgs) -> String {
        format!("Vote to change maps to {}", args.map_name)
    }
    fn min_yes_vote_ratio(&self) -> f32 { 0.5 }
    fn min_votes_required_ratio(&self) -> f32 { 0.3 }
    fn on_success(&self, args: MapVoteArgs) {
        queue_native_command(format!("servertravel {}", args.map_name));
    }
}
