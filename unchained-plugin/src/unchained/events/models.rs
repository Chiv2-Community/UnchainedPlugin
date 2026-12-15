use serenity::all::{RoleId, UserId};
use crate::unchained::features::discord::DiscordConfig;
use unchained_sdk::Chivalry2::TBL::{EChatType::EChatType, EFaction::EFaction};
use strum::{Display, IntoStaticStr};
use itertools::Itertools;
use std::fmt;

use super::combat::{CombatActor, DamageSource};

/// Triggered when a player joins the game server
#[derive(Debug, Clone)]
pub struct Join {
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct Leave {
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct Crash {
    pub event_type: String,
    pub event_trace: Vec<String>,
}

/// Triggered when a kill occurs (Data-heavy event)
#[derive(Debug, Clone)]
pub struct Kill {
    pub killer: CombatActor,
    pub victim: CombatActor,
    pub killers: Vec<CombatActor>,
    pub kill_reason: String,
    pub random_seed: i32,
    pub dead_character_id: u8,
    pub attach_to_projectile: bool,
    pub source: Damage,
}

/// Triggered when the server changes maps
#[derive(Debug, Clone)]
pub struct MapChange {
    pub new_map_url: String,
    pub new_map_name: String,
}

/// Triggered when a match finishes (before the map change)
#[derive(Debug, Clone)]
pub struct MatchEnd {
    pub winner_team: String,
    pub final_score: String,
}


#[derive(Debug, Display, Clone, Copy, PartialEq, Eq, IntoStaticStr)]
pub enum ChatSource {
    Discord(ChatType),
    Console(ChatType),
    #[strum(to_string = "Game")]
    Native(NativeChat),
}

#[derive(Debug, Display, Clone, Copy, PartialEq, Eq, IntoStaticStr)]
pub enum ChatType { Admin, Global, Team }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameChatMessage {
    pub chat_source: ChatSource,
    pub sender: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeChat {
    Player { channel: EChatType, faction: Option<EFaction> },
    System { channel: EChatType },
}

impl GameChatMessage {
    pub fn chat_type(&self) -> ChatType {
        match self.chat_source {
            ChatSource::Discord(channel) | ChatSource::Console(channel) => channel,
            ChatSource::Native(NativeChat::Player { channel, .. }) => match channel {
                EChatType::AllSay => ChatType::Global,
                EChatType::Admin => ChatType::Admin,
                _ => ChatType::Team,
            },
            ChatSource::Native(NativeChat::System { .. }) => ChatType::Global,
        }
    }

    pub fn faction(&self) -> &'static str {
        match self.chat_source {
            ChatSource::Discord(_) => "Discord",
            ChatSource::Native(NativeChat::System { .. }) => "System",
            ChatSource::Native(NativeChat::Player { faction, .. }) => faction.map(EFaction::as_str).unwrap_or("Unknown"),
            ChatSource::Console(_) => "Console",
        }
    }

    pub fn chat_label(&self) -> String {
        let label = match self.chat_source {
            ChatSource::Discord(_) => "Discord",
            ChatSource::Console(channel) => channel.into(),
            ChatSource::Native(NativeChat::System { channel: EChatType::AllSay }) if !self.sender.is_empty() => "All",
            ChatSource::Native(NativeChat::System { .. }) => "System",
            ChatSource::Native(NativeChat::Player { channel, faction }) => match channel {
                EChatType::AllSay => "All",
                EChatType::ServerSay => "System",
                EChatType::Spectator => "Spectator",
                EChatType::TeamSay if faction == Some(EFaction::None) => "Spectator",
                EChatType::TeamSay => self.faction(),
                _ => channel.as_str(),
            },
        };
        label.to_ascii_uppercase()
    }

    /// Only non-command native global player records may be relayed externally.
    pub fn is_relayable(&self) -> bool {
        match self.chat_source {
            ChatSource::Native(NativeChat::Player { channel: EChatType::AllSay, .. }) => !self.message.starts_with('!'),
            ChatSource::Native(_) => false,
            ChatSource::Discord(_) | ChatSource::Console(_) => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Display)]
pub enum CommandSource {
    GameChat,
    Discord,
    ClientConsole,
    ServerConsole
}

#[derive(Debug, Clone)]
pub struct CommandActor {
    pub identity: ActorIdentity,
    pub display_name: String,
}

pub struct Args<'a>(pub &'a [String]);

impl fmt::Display for Args<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("<none>")
        } else {
            write!(f, "{}", self.0.iter().format(" "))
        }
    }
}

impl CommandActor {
    pub(crate) fn console(is_server: bool) -> (CommandSource, Self) {
        let (source, identity, name) = if is_server {
            (CommandSource::ServerConsole, ActorIdentity::ServerConsole, "Server Console")
        } else {
            (CommandSource::ClientConsole, ActorIdentity::ClientConsole, "Client Console")
        };
        (source, Self {
            identity,
            display_name: name.into(),
        })
    }

    pub fn from_discord(user_id: UserId, username: String, user_roles: &[RoleId], config: &DiscordConfig) -> Self {
        let roles = config.role_map.iter()
            .filter(|(id, _)| user_roles.contains(&RoleId::new(id.get())))
            .map(|(_, role)| role.clone())
            .collect();
        Self {
            display_name: username.clone(),
            identity: ActorIdentity::DiscordUser {
                user_id,
                display_name: username,
                roles,
            },
        }
    }
}

#[derive(Debug, Clone, Display)]
pub enum ActorIdentity {
    /// Constructed after the server validates a player for this exact command declaration.
    AuthorizedRpcPlayer { player_id: u64, command_type: std::any::TypeId },
    ClientConsole,
    ServerConsole,
    GamePlayer {
        player_id: u64,
        display_name: String,
    },
    DiscordUser {
        user_id: UserId,
        display_name: String,
        roles: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub struct CommandRequest {
    pub name: String,
    pub args: Vec<String>,
    pub raw_args: String,
    pub actor: CommandActor,
    pub source: CommandSource,
}

pub type CommandExecuted = CommandRequest;

#[derive(Debug, Clone)]
pub struct CommandRejected {
    pub request: CommandRequest,
    pub rejection_reason: String,
}

#[derive(Debug, Clone)]
pub struct CommandFailed {
    pub request: CommandRequest,
    pub error: String,
}

#[cfg(feature = "server_registration")]
use crate::unchained::features::server_browser::server_metadata::ServerStatus;

/// Triggered when a player uses !admin in-game
#[derive(Debug, Clone)]
pub struct AdminAlert {
    pub reporter: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct DuelStart { pub challenger: String, pub opponent: String }
#[derive(Debug, Clone)]
pub struct Attack { pub attacker: String, pub attack_type: String, pub was_parried: bool }
#[derive(Debug, Clone)]
pub struct Damage {
    pub attacker: String,
    pub victim: String,
    pub attacker_actor: CombatActor,
    pub victim_actor: CombatActor,
    pub damage: DamageSource
}

// --- The Unified GameEvent Enum ---

#[derive(Debug, Clone, IntoStaticStr, Display)]
pub enum GameEvent {
    JoinEvent(Join),
    LeaveEvent(Leave),
    CrashEvent(Crash),
    KillEvent(Kill),
    MapChangeEvent(MapChange),
    MatchEndEvent(MatchEnd), // Never dispatched
    GameChatMessageEvent(GameChatMessage),
    CommandRequestEvent(CommandRequest),
    CommandExecutedEvent(CommandExecuted),
    CommandRejectedEvent(CommandRejected),
    CommandFailedEvent(CommandFailed),
    #[cfg(feature = "server_registration")]
    ServerStatusEvent(ServerStatus),
    AdminAlertEvent(AdminAlert),
    DuelStartEvent(DuelStart), // Never dispatched
    AttackEvent(Attack), // Never dispatched
    DamageEvent(Damage),
    ServerRestartEvent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test_case::test_case(&[], "<none>"; "no_arguments")]
    #[test_case::test_case(&[""], ""; "empty_argument")]
    #[test_case::test_case(&["hello", "🩸"], "hello 🩸"; "unicode_arguments")]
    #[test_case::test_case(&["hello world", "", "last"], "hello world  last"; "spaces_and_empty_argument")]
    fn args_display_joins_arguments(args: &[&str], expected: &str) {
        let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        assert_eq!(Args(&args).to_string(), expected);
    }

    #[test_case::test_case(&[7], &[]; "notification role grants nothing")]
    #[test_case::test_case(&[8], &["admin"]; "admin does not imply moderator")]
    #[test_case::test_case(&[8, 9], &["admin", "referee", "scorekeeper"]; "all matching mappings")]
    #[test_case::test_case(&[], &[]; "no roles")]
    fn discord_actor_roles(roles: &[u64], expected: &[&str]) {
        use std::num::NonZeroU64;
        let config = DiscordConfig {
            bot_token: "unused".into(),
            moderator_mention_role_id: Some(7),
            role_map: vec![
                (NonZeroU64::new(8).unwrap(), "admin".into()),
                (NonZeroU64::new(9).unwrap(), "referee".into()),
                (NonZeroU64::new(9).unwrap(), "scorekeeper".into()),
            ],
            dashboard_channel_id: None,
            general_chat_channel_id: None,
            admin_notification_channel_id: None,
            event_log_channel_id: None,
            mention_on_admin: false,
        };
        let roles = roles.iter().map(|id| RoleId::new(*id)).collect::<Vec<_>>();
        let actor = CommandActor::from_discord(UserId::new(1), "Player".into(), &roles, &config);
        assert!(matches!(actor.identity, ActorIdentity::DiscordUser { roles, .. } if roles == expected));
    }
}
