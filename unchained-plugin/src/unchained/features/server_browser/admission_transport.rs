//! Observe lease evidence without changing the registration SDK's retry policy.
use super::admission::HostAdmissions;
use admission_sdk::{admission::AdmissionVerifier, models::JwksResponse};
use server_browser_client::models::{
    RegistrationResponse, ServerRegistrationRequest, UpdateRegisteredServer, UpdateResponse,
};
use server_browser_client_sdk::{Event, HttpTransport, RegistrationTransport, RequestFailure};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub(super) struct ObservedTransport {
    pub client: HttpTransport,
    pub admissions: Option<Arc<HostAdmissions>>,
    pending: Arc<Mutex<Option<Pending>>>,
}

struct Pending {
    id: String,
    end: Instant,
    registration_keys: Option<JwksResponse>,
}

impl ObservedTransport {
    pub fn new(client: HttpTransport, admissions: Option<Arc<HostAdmissions>>) -> Self {
        Self {
            client,
            admissions,
            pending: Default::default(),
        }
    }

    fn record(
        &self,
        started: Instant,
        id: &str,
        refresh: f64,
        heartbeat: f64,
        registration_keys: Option<JwksResponse>,
    ) {
        if self.admissions.is_some() {
            *self.pending.lock().unwrap() = Duration::try_from_secs_f64(refresh - heartbeat)
                .ok()
                .and_then(|ttl| started.checked_add(ttl))
                .map(|end| Pending {
                    id: id.to_owned(),
                    end,
                    registration_keys,
                });
        }
    }

    /// Called only after the SDK has checked the response and accepted its identity.
    pub fn observe(&self, event: &Event) {
        let Some(state) = &self.admissions else { return };
        match event {
            Event::Registered { .. } | Event::Updated | Event::Heartbeat => {
                let pending = self.pending.lock().unwrap().take();
                if let Some(Pending {
                    id,
                    end,
                    registration_keys,
                }) = pending
                {
                    let issuer = &self.client.configuration().base_path;
                    let published = match registration_keys {
                        Some(keys) => state.publish_registration(issuer, &id, end, keys),
                        None => state.publish(issuer, Some(&id), Some(end)),
                    };
                    if published.is_ok() {
                        return;
                    }
                }
                state.pause();
            }
            Event::RegistrationLost | Event::RetryScheduled(_) => state.pause(),
            _ => {}
        }
    }
}

impl RegistrationTransport for ObservedTransport {
    async fn register(&self, request: ServerRegistrationRequest) -> Result<RegistrationResponse, RequestFailure> {
        let start = Instant::now();
        let response = self.client.register(request).await?;
        // Every registration, including re-registration, fetches the current
        // backend process's key set before its lease can enable admission.
        let config = self.client.configuration();
        let keys = match AdmissionVerifier::new(&config.base_path, &response.server.unique_id) {
            Ok(verifier) => verifier.refresh_keys(&config.client).await.ok(),
            Err(_) => None,
        };
        let keys = Some(keys.unwrap_or_else(|| JwksResponse::new(vec![])));
        self.record(
            start,
            &response.server.unique_id,
            response.refresh_before,
            response.server.last_heartbeat,
            keys,
        );
        Ok(response)
    }

    async fn update(
        &self,
        id: &str,
        key: &str,
        update: UpdateRegisteredServer,
    ) -> Result<UpdateResponse, RequestFailure> {
        let start = Instant::now();
        let response = self.client.update(id, key, update).await?;
        self.record(
            start,
            &response.server.unique_id,
            response.refresh_before,
            response.server.last_heartbeat,
            None,
        );
        Ok(response)
    }

    async fn heartbeat(&self, id: &str, key: &str) -> Result<UpdateResponse, RequestFailure> {
        let start = Instant::now();
        let response = self.client.heartbeat(id, key).await?;
        self.record(
            start,
            &response.server.unique_id,
            response.refresh_before,
            response.server.last_heartbeat,
            None,
        );
        Ok(response)
    }

    async fn delete(&self, id: &str, key: &str) -> Result<(), RequestFailure> {
        if let Some(state) = &self.admissions {
            state.pause();
        }
        self.client.delete(id, key).await
    }
}

/// Runs alongside the SDK driver; login only reads the installed key snapshot.
pub(super) async fn refresh_keys(transport: &ObservedTransport) {
    let Some(state) = &transport.admissions else {
        return std::future::pending().await;
    };
    let config = transport.client.configuration();
    loop {
        let mut delay = 2;
        // A verifier exists only after validation of the configured issuer.
        if let Some(verifier) = state.verifier_for_refresh() {
            if verifier.refresh_keys(&config.client).await.is_ok() {
                delay = 30;
            }
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
}
