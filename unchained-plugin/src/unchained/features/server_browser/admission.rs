//! Registration-bound offline admission state. No network work occurs here.
use admission_sdk::admission::{AdmissionError, AdmissionVerifier};
use admission_sdk::models::{GameAdmissionClaims, JwksResponse};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Debug)]
struct Lease {
    server_id: String,
    issuer: String,
    verifier: Arc<AdmissionVerifier>,
    deadline: Option<Instant>,
}

#[derive(Debug, Default)]
pub struct HostAdmissions {
    lease: Mutex<Option<Lease>>,
}

impl HostAdmissions {
    /// Publish confirmed SDK lease state, preserving replay protection when a
    /// response is lost or a paused/expired registration later renews its lease.
    pub fn publish(
        &self,
        issuer: &str,
        server_id: Option<&str>,
        deadline: Option<Instant>,
    ) -> Result<(), AdmissionError> {
        self.publish_keys(issuer, server_id, deadline, None)
    }

    pub fn publish_registration(
        &self,
        issuer: &str,
        server_id: &str,
        deadline: Instant,
        keys: JwksResponse,
    ) -> Result<(), AdmissionError> {
        self.publish_keys(issuer, Some(server_id), Some(deadline), Some(keys))
    }

    fn publish_keys(
        &self,
        issuer: &str,
        server_id: Option<&str>,
        deadline: Option<Instant>,
        keys: Option<JwksResponse>,
    ) -> Result<(), AdmissionError> {
        let mut lease = self.lease.lock().map_err(|_| AdmissionError::KeysUnavailable)?;
        let Some(server_id) = server_id else {
            *lease = None;
            return Ok(());
        };
        if let Some(current) = lease
            .as_mut()
            .filter(|current| current.server_id == server_id && current.issuer == issuer)
        {
            current.deadline = deadline;
        } else {
            *lease = None;
            *lease = Some(Lease {
                issuer: issuer.to_owned(),
                server_id: server_id.to_owned(),
                verifier: Arc::new(AdmissionVerifier::new(issuer, server_id)?),
                deadline,
            });
        }
        if let (Some(current), Some(keys)) = (lease.as_mut(), keys) {
            if let Err(error) = current.verifier.replace_keys(keys) {
                current.deadline = None;
                return Err(error);
            }
        }
        Ok(())
    }

    /// Stop admitting immediately without forgetting consumed tokens.
    pub fn pause(&self) {
        if let Ok(mut lease) = self.lease.lock() {
            if let Some(lease) = lease.as_mut() {
                lease.deadline = None;
            }
        }
    }

    /// Background workers may refresh this snapshot; obsolete registrations'
    /// snapshots cannot replace the verifier for a newer registration.
    pub fn verifier_for_refresh(&self) -> Option<Arc<AdmissionVerifier>> {
        self.lease
            .lock()
            .ok()?
            .as_ref()
            .map(|lease| Arc::clone(&lease.verifier))
    }

    pub(crate) fn accepts(&self, options: &str) -> bool {
        let Some((account, ticket)) = super::join_options::admission(options) else {
            return false;
        };
        self.consume(ticket).is_ok_and(|claims| claims.sub == account)
    }

    /// Authenticate early without reserving admission; completion still consumes.
    pub fn verify_options(&self, options: &str) -> Result<GameAdmissionClaims, AdmissionError> {
        let (account, token) = super::join_options::admission(options).ok_or(AdmissionError::Rejected)?;
        let lease = self.lease.lock().map_err(|_| AdmissionError::KeysUnavailable)?;
        let lease = lease
            .as_ref()
            .filter(|lease| lease.deadline.is_some_and(|deadline| deadline > Instant::now()))
            .ok_or(AdmissionError::KeysUnavailable)?;
        let claims = lease.verifier.verify(token)?;
        if claims.sub != account {
            return Err(AdmissionError::Rejected);
        }
        Ok(claims)
    }

    /// Verify and consume locally, only within the last confirmed lease.
    pub fn consume(&self, token: &str) -> Result<GameAdmissionClaims, AdmissionError> {
        let lease = self.lease.lock().map_err(|_| AdmissionError::KeysUnavailable)?;
        let lease = lease
            .as_ref()
            .filter(|lease| lease.deadline.is_some_and(|deadline| deadline > Instant::now()))
            .ok_or(AdmissionError::KeysUnavailable)?;
        lease.verifier.consume(token)
    }
}
