use crate::unchained::commands::queue_native_command;
use crate::unchained::modules::vote::VoteType;
use clap::Parser;

#[derive(Parser, Clone, Debug)]
#[command(name = "mod")]
pub struct ModVoteArgs {
    pub mod_name: String,
    pub enable: bool,
}

#[derive(Clone)]
pub struct ModVote;

impl VoteType<ModVoteArgs> for ModVote {
    fn description(&self) -> String { "Vote to enable or disable game modifiers.".into() }
    fn vote_description(&self, args: &ModVoteArgs) -> String {
        let action = if args.enable { "Enable" } else { "Disable" };
        format!("Vote to {} modifier: {}", action, args.mod_name)
    }
    fn min_yes_vote_ratio(&self) -> f32 { 0.6 }
    fn min_votes_required_ratio(&self) -> f32 { 0.5 }
    fn on_success(&self, args: ModVoteArgs) {
        let cmd = if args.enable { "enablemod" } else { "disablemod" };
        queue_native_command(format!("{} {}", cmd, args.mod_name));
    }
}
