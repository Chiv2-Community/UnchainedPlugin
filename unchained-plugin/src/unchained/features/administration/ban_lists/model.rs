//! Shared JSONL bans with explicit account or exact-IP enforcement.
use crate::unchained::features::playfab_id;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BanType {
    #[default]
    Account,
    Ip,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BanKey {
    Playfab(String),
    Ip(IpAddr),
}

impl BanKey {
    /// An audit identity can locate a record without being its enforcement target.
    pub(super) fn enforces(&self, kind: BanType) -> bool {
        matches!(
            (self, kind),
            (Self::Playfab(_), BanType::Account) | (Self::Ip(_), BanType::Ip)
        )
    }
    pub fn playfab(id: &str) -> Result<Self, &'static str> {
        playfab_id::normalize(id).map(Self::Playfab)
    }

    pub fn ip(ip: IpAddr) -> Self {
        Self::Ip(ip.to_canonical())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub name: Option<String>,
    pub playfab_id: Option<String>,
    pub network_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForcedExpiration {
    pub expired_by: Identity,
    pub date: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl ForcedExpiration {
    pub(super) fn normalize(&mut self) -> Result<(), &'static str> {
        self.expired_by.normalize()?;
        if self.reason.as_ref().is_some_and(|reason| reason.len() > 4096) {
            return Err("unban reason exceeds limit");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ban {
    #[serde(default)]
    pub ban_type: BanType,
    pub offender: Identity,
    pub banned_by: Identity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiration: Option<DateTime<Utc>>,
    pub time_of_ban: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ban_duration: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forced_expiration: Option<ForcedExpiration>,
}

impl Identity {
    #[cfg(any(feature = "cli_commands", test))]
    pub fn console() -> Self {
        Self {
            name: Some("Server Console".into()),
            ..Self::default()
        }
    }

    pub(super) fn player_key(&self) -> Option<BanKey> {
        self.playfab_id
            .clone()
            .map(BanKey::Playfab)
            .or_else(|| self.ip_address.map(BanKey::ip))
    }

    pub(super) fn normalize(&mut self) -> Result<(), &'static str> {
        self.ip_address = self.ip_address.map(|ip| ip.to_canonical());
        if self.name.as_ref().is_some_and(|s| s.len() > 512) || self.network_id.as_ref().is_some_and(|s| s.len() > 512)
        {
            return Err("identity field exceeds limit");
        }
        if let Some(id) = &mut self.playfab_id {
            *id = playfab_id::normalize(id)?;
        }
        Ok(())
    }
}

impl Ban {
    /// An unban changes forced_expiration, not the identity of the original record.
    pub(super) fn record_id(&self) -> impl Eq + std::hash::Hash + '_ {
        (
            self.ban_type,
            self.time_of_ban,
            &self.offender,
            &self.banned_by,
            self.reason.as_deref(),
            self.ban_duration.as_deref(),
            self.expiration,
        )
    }
    pub fn normalize(&mut self) -> Result<(), &'static str> {
        self.offender.normalize()?;
        self.banned_by.normalize()?;
        if let Some(forced) = &mut self.forced_expiration {
            forced.normalize()?;
            if forced.date < self.time_of_ban {
                return Err("forced expiration precedes ban creation");
            }
        }
        match self.ban_type {
            BanType::Account if self.offender.playfab_id.is_none() => return Err("offender PlayFab ID is required"),
            BanType::Ip if self.offender.ip_address.is_none() => return Err("offender IP address is required"),
            _ => {}
        }
        if self.reason.as_ref().is_some_and(|s| s.len() > 4096)
            || self.ban_duration.as_ref().is_some_and(|s| s.len() > 128)
        {
            return Err("ban field exceeds limit");
        }
        if let (None, Some(text)) = (self.expiration, self.ban_duration.as_deref()) {
            let duration = humantime::parse_duration(text).map_err(|_| "invalid ban duration")?;
            let delta = chrono::TimeDelta::from_std(duration).map_err(|_| "ban duration overflow")?;
            self.expiration = Some(
                self.time_of_ban
                    .checked_add_signed(delta)
                    .ok_or("ban expiration overflow")?,
            );
        }
        if self.expiration.is_some_and(|expiration| expiration < self.time_of_ban) {
            return Err("ban expires before its creation");
        }
        Ok(())
    }

    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.time_of_ban <= now && self.effective_expiration().is_none_or(|expiration| expiration > now)
    }

    pub fn effective_expiration(&self) -> Option<DateTime<Utc>> {
        self.expiration
            .into_iter()
            .chain(self.forced_expiration.as_ref().map(|f| f.date))
            .min()
    }

    pub fn playfab_id(&self) -> &str {
        self.offender.playfab_id.as_deref().unwrap_or_default()
    }

    pub fn key(&self) -> Option<BanKey> {
        match self.ban_type {
            BanType::Account => self.offender.playfab_id.clone().map(BanKey::Playfab),
            BanType::Ip => self.offender.ip_address.map(BanKey::ip),
        }
    }

    pub(super) fn indexes(&self) -> impl Iterator<Item = BanKey> {
        self.offender
            .playfab_id
            .clone()
            .map(BanKey::Playfab)
            .into_iter()
            .chain(self.offender.ip_address.map(BanKey::Ip))
    }
}

#[derive(Clone, Debug)]
pub enum Change {
    Ban(Ban),
    Unban {
        key: BanKey,
        forced_expiration: ForcedExpiration,
    },
}

impl Ban {
    pub fn expire_if_matching(&mut self, key: &BanKey, forced: &ForcedExpiration) -> bool {
        if self.key().as_ref() != Some(key) || !self.is_active(forced.date) {
            return false;
        }
        self.forced_expiration = Some(forced.clone());
        true
    }
}
