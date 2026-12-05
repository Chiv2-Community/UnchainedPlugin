//! Shared LJSON bans with explicit account or exact-IP enforcement.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    pub fn playfab(id: &str) -> Result<Self, &'static str> {
        if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid PlayFab ID");
        }
        Ok(Self::Playfab(id.to_ascii_uppercase()))
    }

    pub fn ip(ip: IpAddr) -> Self {
        Self::Ip(ip.to_canonical())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub name: Option<String>,
    pub playfab_id: Option<String>,
    pub network_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForcedExpiration {
    pub expired_by: Identity,
    pub date: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiration: Option<DateTime<Utc>>,
    pub time_of_ban: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ban_duration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced_expiration: Option<ForcedExpiration>,
}

impl Identity {
    pub fn console() -> Self {
        Self {
            name: Some("Server Console".into()),
            ..Self::default()
        }
    }

    pub(super) fn normalize(&mut self) -> Result<(), &'static str> {
        self.ip_address = self.ip_address.map(|ip| ip.to_canonical());
        if self.name.as_ref().is_some_and(|s| s.len() > 512) || self.network_id.as_ref().is_some_and(|s| s.len() > 512)
        {
            return Err("identity field exceeds limit");
        }
        if let Some(id) = &mut self.playfab_id {
            if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("invalid PlayFab ID");
            }
            id.make_ascii_uppercase();
        }
        Ok(())
    }
}

impl Ban {
    pub fn normalize(&mut self) -> Result<(), &'static str> {
        self.offender.normalize()?;
        self.banned_by.normalize()?;
        if let Some(forced) = &mut self.forced_expiration {
            forced.normalize()?;
            if forced.date < self.time_of_ban {
                return Err("forced expiration precedes ban creation");
            }
        }
        if self.key().is_none() {
            return Err(match self.ban_type {
                BanType::Account => "offender PlayFab ID is required",
                BanType::Ip => "offender IP address is required",
            });
        }
        if self.reason.as_ref().is_some_and(|s| s.len() > 4096)
            || self.ban_duration.as_ref().is_some_and(|s| s.len() > 128)
        {
            return Err("ban field exceeds limit");
        }
        self.expiration = self.natural_expiration()?;
        if self.expiration.is_some_and(|expiration| expiration < self.time_of_ban) {
            return Err("ban expires before its creation");
        }
        Ok(())
    }

    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.effective_expiration().is_none_or(|expiration| expiration > now)
    }

    pub(super) fn natural_expiration(&self) -> Result<Option<DateTime<Utc>>, &'static str> {
        if self.expiration.is_some() {
            return Ok(self.expiration);
        }
        self.ban_duration.as_deref().map(|text| {
            let duration = humantime::parse_duration(text).map_err(|_| "invalid ban duration")?;
            let duration = chrono::TimeDelta::from_std(duration).map_err(|_| "ban duration overflow")?;
            self.time_of_ban.checked_add_signed(duration).ok_or("ban expiration overflow")
        }).transpose()
    }

    pub fn effective_expiration(&self) -> Option<DateTime<Utc>> {
        match (
            self.expiration,
            self.forced_expiration.as_ref().map(|forced| forced.date),
        ) {
            (Some(natural), Some(forced)) => Some(natural.min(forced)),
            (natural, forced) => natural.or(forced),
        }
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
}
