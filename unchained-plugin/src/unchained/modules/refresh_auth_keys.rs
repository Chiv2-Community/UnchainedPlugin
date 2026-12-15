use crate::unchained::{
    commands::Command,
    events::models::CommandRequest,
    features::auth::keys,
};
use async_trait::async_trait;
use clap::Parser;

#[unchained_plugin_proc_macros::game_command(
    input(server_console), role = "admin", name = "refresh-auth-keys",
    about = "Refresh the configured admission issuer's signing keys"
)]
#[derive(Parser)]
pub struct RefreshAuthKeysArgs {}

pub struct RefreshAuthKeys;

#[async_trait]
impl Command<RefreshAuthKeysArgs> for RefreshAuthKeys {
    async fn execute(&self, _: RefreshAuthKeysArgs, _: &CommandRequest) {
        match keys::refresh().await {
            Ok(count) => sinfo!("Refreshed admission signing keys ({count} keys)"),
            Err(_) => swarn!("Could not refresh signing keys from the configured admission issuer"),
        }
    }
}

#[cfg(test)]
#[test]
fn refresh_requires_the_admin_console_and_accepts_no_issuer_override() {
    use crate::unchained::commands::{CommandHandler, ErasedCommand, RpcRole};
    use crate::unchained::events::models::CommandSource;
    let handler = CommandHandler::new(RefreshAuthKeys);
    assert!(handler.sources().allowed().eq([CommandSource::ServerConsole]));
    assert_eq!(handler.declaration().unwrap().rpc, Some(RpcRole::Required("admin")));
    assert!(RefreshAuthKeysArgs::try_parse_from(["refresh-auth-keys"]).is_ok());
    assert!(RefreshAuthKeysArgs::try_parse_from(["refresh-auth-keys", "https://other.example"]).is_err());
}
