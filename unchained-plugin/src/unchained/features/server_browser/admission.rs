//! Native option parsing and claimed-account matching around SDK admission state.
use admission_sdk::{
    admission::{AdmissionError, AdmissionVerifier},
    admission_lease::AdmissionLease,
    models::{GameAdmissionClaims, JwksResponse},
};
use std::{sync::Arc, time::Instant};

#[derive(Debug, Default)]
pub struct HostAdmissions {
    lease: AdmissionLease,
}

impl HostAdmissions {
    pub fn publish(
        &self,
        issuer: &str,
        server_id: Option<&str>,
        deadline: Option<Instant>,
    ) -> Result<(), AdmissionError> {
        self.lease.publish(issuer, server_id, deadline, None)
    }

    pub fn publish_registration(
        &self,
        issuer: &str,
        server_id: &str,
        deadline: Instant,
        keys: JwksResponse,
    ) -> Result<(), AdmissionError> {
        self.lease.publish(issuer, Some(server_id), Some(deadline), Some(keys))
    }

    pub fn pause(&self) {
        self.lease.pause();
    }

    pub fn verifier_for_refresh(&self) -> Option<Arc<AdmissionVerifier>> {
        self.lease.verifier_for_refresh()
    }

    pub(crate) fn accepts(&self, options: &str) -> bool {
        // Check account equality before consuming, including in gate-only mode.
        let Ok(claims) = self.verify_options(options) else {
            return false;
        };
        let Some((_, token)) = super::join_options::admission(options) else {
            return false;
        };
        self.consume(token).is_ok_and(|consumed| consumed.sub == claims.sub)
    }

    pub fn verify_options(&self, options: &str) -> Result<GameAdmissionClaims, AdmissionError> {
        let (account, token) = super::join_options::admission(options).ok_or(AdmissionError::Rejected)?;
        let claims = self.lease.verify(token)?;
        if claims.sub != account {
            return Err(AdmissionError::Rejected);
        }
        Ok(claims)
    }

    pub fn consume(&self, token: &str) -> Result<GameAdmissionClaims, AdmissionError> {
        self.lease.consume(token)
    }
}
