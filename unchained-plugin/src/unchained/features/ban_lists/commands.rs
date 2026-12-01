//! Moderation command handlers. Callers must authorize the invoking actor first.
use super::{
    model::{Ban, BanType, Identity},
    BanStore,
};
use chrono::Utc;
use std::net::IpAddr;

pub enum IpCommand {
    Ban {
        ip: IpAddr,
        hours: Option<u32>,
        reason: Option<String>,
    },
    Unban {
        ip: IpAddr,
        reason: Option<String>,
    },
}

fn word(input: &str) -> (&str, &str) {
    let input = input.trim_start();
    input.split_once(char::is_whitespace).unwrap_or((input, ""))
}

fn reason(input: &str) -> Result<Option<String>, String> {
    let input = input.trim();
    let input = if let Some(quoted) = input.strip_prefix('"') {
        quoted.strip_suffix('"').ok_or("Unterminated reason quote")?
    } else {
        input
    };
    if input.len() > 4096 {
        return Err("Reason exceeds 4096 UTF-8 bytes".into());
    }
    Ok((!input.is_empty()).then(|| input.to_owned()))
}

pub struct HistoryCommand {
    query: String,
}

impl HistoryCommand {
    pub fn parse(input: &str) -> Result<Option<Self>, String> {
        let (command, query) = word(input);
        if !command.eq_ignore_ascii_case("banhistory") {
            return Ok(None);
        }
        let query = query.trim();
        let query = if let Some(quoted) = query.strip_prefix('"') {
            quoted.strip_suffix('"').ok_or("Unterminated player name quote")?
        } else {
            query
        };
        if query.trim().is_empty() || query.len() > 512 {
            return Err("Usage: banhistory <player name, PlayFab ID, or IP>".into());
        }
        Ok(Some(Self {
            query: query.to_owned(),
        }))
    }

    /// Return private moderation output after the caller's permission check.
    pub fn execute(self, store: &BanStore) -> Result<String, String> {
        let snapshot = store.snapshot()?;
        if let Some(error) = snapshot.error {
            return Err(error);
        }
        Ok(super::render::history(&snapshot.entries, &self.query))
    }
}

impl IpCommand {
    pub fn parse(input: &str) -> Result<Option<Self>, String> {
        let (command, rest) = word(input);
        let ban = command.eq_ignore_ascii_case("BanByIp");
        if !ban && !command.eq_ignore_ascii_case("UnbanByIp") {
            return Ok(None);
        }
        let (address, rest) = word(rest);
        let ip: IpAddr = address
            .parse()
            .map_err(|_| "Expected an exact IPv4 or IPv6 address (no port or CIDR)")?;
        let ip = ip.to_canonical();
        if ban {
            let (duration, rest) = word(rest);
            let hours = if duration.eq_ignore_ascii_case("permanent") {
                None
            } else {
                Some(
                    duration
                        .parse::<u32>()
                        .ok()
                        .filter(|hours| *hours > 0)
                        .ok_or("Usage: BanByIp <IP> <positive hours|permanent> [reason]")?,
                )
            };
            Ok(Some(Self::Ban {
                ip,
                hours,
                reason: reason(rest)?,
            }))
        } else {
            Ok(Some(Self::Unban {
                ip,
                reason: reason(rest)?,
            }))
        }
    }

    /// Queue an operation after native/plugin permission validation, with a trusted actor snapshot.
    pub fn execute(self, store: &BanStore, actor: Identity) -> Result<(), String> {
        match self {
            Self::Ban { ip, hours, reason } => store.ban(Ban {
                ban_type: BanType::Ip,
                offender: Identity {
                    ip_address: Some(ip),
                    ..Identity::default()
                },
                banned_by: actor,
                reason,
                expiration: None,
                time_of_ban: Utc::now(),
                ban_duration: hours.map(|hours| format!("{hours} hours")),
                forced_expiration: None,
            }),
            Self::Unban { ip, reason } => store.unban_ip(ip, actor, reason),
        }
    }
}
