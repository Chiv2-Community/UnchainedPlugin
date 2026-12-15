use strum::{Display, VariantArray};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Display, VariantArray)]
pub enum CommandSource {
    ServerConsole,
    ClientConsole,
    GameChat,
    Discord,
}

impl CommandSource {
    pub const ALL: &'static [Self] = Self::VARIANTS;

    pub fn is_console(self) -> bool {
        matches!(self, Self::ServerConsole | Self::ClientConsole)
    }
}

/// Routing metadata emitted by `#[game_command]`.
#[derive(Debug)]
pub struct CommandDeclaration {
    pub name: fn() -> String,
    pub command_type: std::any::TypeId,
    pub sources: &'static [CommandSource],
    /// `None` is local execution. Every RPC has a server-side role policy.
    pub rpc: Option<RpcRole>,
    /// Restrict Discord without forwarding a local console command to the server.
    pub discord_role: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RpcRole {
    /// Use the native validator's requirement for the original command.
    Inherit,
    Required(&'static str),
}

inventory::collect!(CommandDeclaration);

pub trait CommandArgs: clap::Parser + Send + Sync + 'static {
    const DECLARATION: CommandDeclaration;
}
