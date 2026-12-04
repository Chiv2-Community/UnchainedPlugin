//! Moderation CLI definitions. Dispatch must authorize the actor before execution.
use crate::unchained::features::ban_lists::{
    model::{Ban, BanType, Identity},
    render, BanStore,
};
use chrono::Utc;
use clap::Parser;
use std::{net::IpAddr, num::NonZeroU32};

#[derive(Clone, Copy)]
enum Duration {
    Permanent,
    Hours(NonZeroU32),
}

impl std::str::FromStr for Duration {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.eq_ignore_ascii_case("permanent") {
            Ok(Self::Permanent)
        } else {
            value.parse().map(Self::Hours).map_err(|_| "Expected positive hours or permanent")
        }
    }
}

fn reason(words: Vec<String>) -> Result<Option<String>, String> {
    let text = words.join(" ");
    if text.len() > 4096 {
        return Err("Reason exceeds 4096 UTF-8 bytes".into());
    }
    Ok((!text.is_empty()).then_some(text))
}

#[derive(Parser)]
#[command(name = "BanByIp", about = "Ban an exact IP address")]
pub struct BanByIp {
    ip: IpAddr,
    duration: Duration,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    reason: Vec<String>,
}

impl BanByIp {
    pub fn execute(self, store: &BanStore, actor: Identity) -> Result<(), String> {
        store.ban(Ban {
            ban_type: BanType::Ip,
            offender: Identity {
                ip_address: Some(self.ip.to_canonical()),
                ..Identity::default()
            },
            banned_by: actor,
            reason: reason(self.reason)?,
            expiration: None,
            time_of_ban: Utc::now(),
            ban_duration: match self.duration {
                Duration::Permanent => None,
                Duration::Hours(hours) => Some(format!("{hours} hours")),
            },
            forced_expiration: None,
        })
    }
}

#[derive(Parser)]
#[command(name = "UnbanByIp", about = "Remove a ban on an exact IP address")]
pub struct UnbanByIp {
    ip: IpAddr,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    reason: Vec<String>,
}

impl UnbanByIp {
    pub fn execute(self, store: &BanStore, actor: Identity) -> Result<(), String> {
        store.unban_ip(self.ip.to_canonical(), actor, reason(self.reason)?)
    }
}

#[derive(Parser)]
#[command(name = "banhistory", about = "Show moderation history for a name, PlayFab ID, or IP")]
pub struct BanHistory {
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    query: Vec<String>,
}

impl BanHistory {
    pub fn execute(self, store: &BanStore) -> Result<String, String> {
        let query = self.query.join(" ");
        if query.trim().is_empty() || query.len() > 512 {
            return Err("Expected a nonempty query of at most 512 UTF-8 bytes".into());
        }
        let snapshot = store.snapshot()?;
        if let Some(error) = snapshot.error {
            return Err(error);
        }
        Ok(render::history(&snapshot.entries, &query))
    }
}
