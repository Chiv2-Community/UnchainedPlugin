use unchained_sdk::Chivalry2::TBL::{EChatType::EChatType, EFaction::EFaction};
use strum::{Display, IntoStaticStr};

use super::combat::{CombatActor, DamageSource};

#[derive(Debug, Clone)]
pub struct Crash {
    pub event_type: String,
    pub event_trace: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Kill {
    pub killer: CombatActor,
    pub victim: CombatActor,
    pub other_killers: Vec<CombatActor>,
    pub kill_reason: &'static str,
    pub random_seed: i32,
    pub dead_character_id: u8,
    pub attach_to_projectile: bool,
    pub damage: DamageSource,
}

#[derive(Debug, Clone)]
pub struct MatchEnd {
    pub winner_team: String,
    pub final_score: String,
}

#[derive(Debug, Clone)]
pub struct Attack {
    pub attacker: String,
    pub attack_type: String,
    pub was_parried: bool,
}

#[derive(Debug, Clone)]
pub struct Damage {
    pub attacker: CombatActor,
    pub victim: CombatActor,
    pub damage: DamageSource,
}


#[derive(Debug, Display, Clone, Copy, PartialEq, Eq, IntoStaticStr)]
pub enum ChatSource {
    Discord,
    #[strum(to_string = "Game")]
    Player { channel: EChatType, faction: Option<EFaction> },
    #[strum(to_string = "Game")]
    System { channel: EChatType },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameChatMessage {
    pub chat_source: ChatSource,
    pub sender: String,
    pub message: String,
}

impl GameChatMessage {
    pub fn channel(&self) -> &'static str {
        match self.chat_source {
            ChatSource::Discord => "Global",
            ChatSource::Player { channel, .. } | ChatSource::System { channel } => channel.as_str(),
        }
    }

    pub fn is_public_player_chat(&self) -> bool {
        matches!(self.chat_source, ChatSource::Player { channel: EChatType::AllSay, .. })
            && !self.message.starts_with('!')
    }
}

pub use crate::unchained::commands::CommandSource;

impl CommandSource {
    pub(crate) fn console(is_server: bool) -> Self {
        if is_server { Self::ServerConsole } else { Self::ClientConsole }
    }
}

#[derive(Debug, Clone)]
pub struct CommandActor {
    pub identity: ActorIdentity,
    pub display_name: String,
}

impl CommandActor {
    pub(crate) fn player(player_id: u64, display_name: String) -> Self {
        Self { identity: ActorIdentity::GamePlayer { player_id }, display_name }
    }

    pub(crate) fn console(is_server: bool) -> Self {
        if is_server {
            Self { identity: ActorIdentity::ServerConsole, display_name: "Server Console".into() }
        } else {
            Self { identity: ActorIdentity::ClientConsole, display_name: "Client Console".into() }
        }
    }
}

#[derive(Debug, Clone)]
pub enum RolePrincipal {
    LocalHost,
    Account(String),
}

#[derive(Debug, Clone, Display)]
pub enum ActorIdentity {
    /// Constructed after the server validates a player for this exact command declaration.
    AuthorizedRpcPlayer { player_id: u64, principal: Option<RolePrincipal>, command_type: std::any::TypeId },
    ClientConsole,
    ServerConsole,
    GamePlayer { player_id: u64 },
    DiscordUser {
        user_id: u64,
        channel_id: u64,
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

impl CommandRequest {
    pub(crate) fn rejected(self, reason: RejectionReason) -> GameEvent {
        swarn!("Command '{}' rejected: {reason}", self.name);
        GameEvent::CommandRejectedEvent(CommandRejected { request: self, rejection_reason: reason })
    }
}

#[derive(Debug, Clone)]
pub struct CommandRejected {
    pub request: CommandRequest,
    pub rejection_reason: RejectionReason,
}

#[derive(Debug, Clone, Display)]
pub enum RejectionReason {
    #[strum(to_string = "{0}")]
    Unauthorized(String),
    #[strum(to_string = "{0}")]
    InvalidInput(String),
}

#[derive(Debug, Clone)]
pub struct CommandFailed {
    pub request: CommandRequest,
    pub error: String,
}

#[cfg(feature = "server_registration")]
use crate::unchained::features::server_browser::server_metadata::ServerStatus;

/// Triggered by !admin-alert.
#[derive(Debug, Clone)]
pub struct AdminAlert {
    pub reporter: String,
    pub reason: String,
}

#[derive(Debug, Clone, IntoStaticStr, Display)]
pub enum GameEvent {
    JoinEvent(String),
    LeaveEvent(String),
    CrashEvent(Crash),
    KillEvent(Kill),
    MapChangeEvent(String),
    MatchEndEvent(MatchEnd),
    GameChatMessageEvent(GameChatMessage),
    CommandRequestEvent(CommandRequest),
    CommandExecutedEvent(CommandRequest),
    CommandRejectedEvent(CommandRejected),
    CommandFailedEvent(CommandFailed),
    #[cfg(feature = "server_registration")]
    ServerStatusEvent(ServerStatus),
    AdminAlertEvent(AdminAlert),
    AttackEvent(Attack),
    DamageEvent(Damage),
    ServerRestartEvent
}
