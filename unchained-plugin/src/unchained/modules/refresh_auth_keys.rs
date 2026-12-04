use crate::unchained::{
    commands::Command,
    events::models::{CommandRequest, CommandSource, PermissionFlags},
    features::auth::keys,
};
use async_trait::async_trait;
use clap::Parser;

#[derive(Parser)]
#[command(name = "refresh-auth-keys", about = "Refresh the configured admission issuer's signing keys")]
pub struct RefreshAuthKeysArgs {}

pub struct RefreshAuthKeys;

#[async_trait]
impl Command<RefreshAuthKeysArgs> for RefreshAuthKeys {
    fn required_permissions(&self) -> PermissionFlags {
        PermissionFlags::ADMIN
    }
    fn required_source(&self) -> Option<CommandSource> {
        Some(CommandSource::ServerConsole)
    }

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
    assert_eq!(RefreshAuthKeys.required_source(), Some(CommandSource::ServerConsole));
    assert_eq!(RefreshAuthKeys.required_permissions(), PermissionFlags::ADMIN);
    assert!(RefreshAuthKeysArgs::try_parse_from(["refresh-auth-keys"]).is_ok());
    assert!(RefreshAuthKeysArgs::try_parse_from(["refresh-auth-keys", "https://other.example"]).is_err());
}
