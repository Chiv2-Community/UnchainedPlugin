use clap::{CommandFactory, Parser};
use crate::unchained::commands::{help_parts, queue_native_command};
use crate::unchained::events::{bus::EventPublisher, models::GameEvent};

#[derive(Parser, Debug)]
#[command(name = "vote", disable_help_subcommand = true)]
pub(super) enum Vote {
    /// Add AI bots to the current game.
    AddBots { count: i32 },
    /// Change the server to a new map.
    Map { map_name: String },
    /// Enable or disable a game modifier.
    Mod {
        mod_name: String,
        #[arg(action = clap::ArgAction::Set)]
        enable: bool,
    },
    /// End the current match immediately.
    NextMap,
    /// Remove all AI bots.
    NoBots,
    /// Restart the server.
    RestartServer,
    /// Change game speed (100 is normal, 200 is double).
    Speed { speed: u32 },
}

impl Vote {
    pub(super) fn help() -> String {
        use std::{fmt::Write, sync::LazyLock};
        static HELP: LazyLock<String> = LazyLock::new(|| {
            let mut help = String::from("Available Votes:\n");
            for cmd in Vote::command().get_subcommands() {
                let (usage, about) = help_parts(cmd);
                writeln!(help, "!vote {usage} - {about}").unwrap();
            }
            help
        });
        HELP.clone()
    }

    /// Minimum turnout and yes fraction, respectively.
    pub(super) fn thresholds(&self) -> (f32, f32) {
        match self {
            Self::AddBots { .. } | Self::Map { .. } => (0.3, 0.5),
            Self::NoBots => (0.1, 0.5),
            Self::Mod { .. } | Self::NextMap | Self::Speed { .. } => (0.5, 0.6),
            Self::RestartServer => (0.75, 0.75),
        }
    }

    pub(super) fn description(&self) -> String {
        match self {
            Self::AddBots { count } => format!("Vote to add {count} AI bots"),
            Self::Map { map_name } => format!("Vote to change maps to {map_name}"),
            Self::Mod { mod_name, enable } => {
                let action = if *enable { "enable" } else { "disable" };
                format!("Vote to {action} modifier: {mod_name}")
            }
            Self::NextMap => "Vote to end the current match immediately.".into(),
            Self::NoBots => "Vote to remove all AI bots".into(),
            Self::RestartServer => "Vote to restart the server".into(),
            Self::Speed { speed } => format!("Vote to set game speed to {speed}%"),
        }
    }

    pub(super) async fn execute(self, events: EventPublisher<GameEvent>) {
        match self {
            Self::AddBots { count } => queue_native_command(format!("addplayerbots {count}")),
            Self::Map { map_name } => queue_native_command(format!("servertravel {map_name}")),
            Self::Mod { mod_name, enable } => {
                let cmd = if enable { "enablemod" } else { "disablemod" };
                queue_native_command(format!("{cmd} {mod_name}"));
            }
            Self::NextMap => queue_native_command("tbsendgame 1"),
            Self::NoBots => queue_native_command("disablespawningbots"),
            Self::Speed { speed } => queue_native_command(format!("slomo {:.2}", speed as f64 / 100.0)),
            Self::RestartServer => {
                events.publish(GameEvent::ServerRestartEvent);
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                #[cfg(feature = "server_registration")]
                crate::unchained::features::server_browser::registration::shutdown().await;
                // Ask the launcher to restart.
                std::process::exit(-67);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn modifier_vote_requires_an_explicit_boolean_and_keeps_the_name() {
    assert!(Vote::try_parse_from(["vote", "mod", "FastMode", "maybe"]).is_err());
    assert!(matches!(
        Vote::try_parse_from(["vote", "mod", "FastMode", "false"]),
        Ok(Vote::Mod { mod_name, enable: false }) if mod_name == "FastMode"
    ));
}
