use crate::unchained::{
    commands::Command,
    events::models::{CommandRequest, CommandSource, PermissionFlags},
    features::server_browser::http,
    tools::hook_globals::globals,
};
use async_trait::async_trait;
use clap::Parser;
use server_browser_client_sdk::admission::AdmissionVerifier;
use std::sync::Arc;

#[derive(Parser)]
#[command(name = "refresh-auth-keys", about = "Refresh the configured admission issuer's signing keys")]
pub struct RefreshAuthKeysArgs {}

pub struct RefreshAuthKeys;

fn current_verifier() -> Option<Arc<AdmissionVerifier>> {
    let registration = globals().registration.lock().ok()?;
    registration.as_ref()?.admissions().ok()?.verifier_for_refresh()
}

#[async_trait]
impl Command<RefreshAuthKeysArgs> for RefreshAuthKeys {
    fn required_permissions(&self) -> PermissionFlags {
        PermissionFlags::ADMIN
    }
    fn required_source(&self) -> Option<CommandSource> {
        Some(CommandSource::ServerConsole)
    }

    async fn execute(&self, _: RefreshAuthKeysArgs, _: &CommandRequest) {
        let transport = http::client();
        let Some(verifier) = current_verifier() else {
            match AdmissionVerifier::check_issuer_keys(transport).await {
                Ok(()) => sinfo!("Fetched and validated issuer keys; no admission verifier is active"),
                Err(_) => swarn!("Could not fetch usable signing keys from the configured admission issuer"),
            }
            return;
        };
        match verifier.refresh_keys(&transport.configuration().client).await {
            Ok(keys) if current_verifier().is_some_and(|v| Arc::ptr_eq(&v, &verifier)) => {
                sinfo!("Refreshed admission signing keys ({} keys)", keys.keys.len());
            }
            Ok(_) => swarn!("Registration changed during key refresh; retry refresh-auth-keys"),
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
