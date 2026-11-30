//! Observe lease evidence without changing the registration SDK's retry policy.
use super::admission::HostAdmissions;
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
    pending: Arc<Mutex<Option<(String, Instant)>>>,
}

impl ObservedTransport {
    pub fn new(client: HttpTransport, admissions: Option<Arc<HostAdmissions>>) -> Self {
        Self {
            client,
            admissions,
            pending: Default::default(),
        }
    }

    fn record(&self, started: Instant, id: &str, refresh: f64, heartbeat: f64) {
        if self.admissions.is_some() {
            *self.pending.lock().unwrap() = Duration::try_from_secs_f64(refresh - heartbeat)
                .ok()
                .and_then(|ttl| started.checked_add(ttl))
                .map(|end| (id.to_owned(), end));
        }
    }

    /// Called only after the SDK has checked the response and accepted its identity.
    pub fn observe(&self, event: &Event) {
        let Some(state) = &self.admissions else { return };
        match event {
            Event::Registered { .. } | Event::Updated | Event::Heartbeat => {
                let pending = self.pending.lock().unwrap().take();
                if let Some((id, end)) = pending {
                    if state
                        .publish(&self.client.configuration().base_path, Some(&id), Some(end))
                        .is_ok()
                    {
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
        self.record(
            start,
            &response.server.unique_id,
            response.refresh_before,
            response.server.last_heartbeat,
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
    let url = format!("{}/api/v1/game-join-jwks.json", config.base_path);
    loop {
        let mut delay = 2;
        // A verifier exists only after validation of the configured issuer.
        if let Some(verifier) = state.verifier_for_refresh() {
            let fetch = async {
                let mut response = config.client.get(&url).send().await.ok()?.error_for_status().ok()?;
                if !response.status().is_success() {
                    return None;
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response.chunk().await.ok()? {
                    if chunk.len() > 32_768 - bytes.len() {
                        return None;
                    }
                    bytes.extend_from_slice(&chunk);
                }
                verifier.replace_keys(serde_json::from_slice(&bytes).ok()?).ok()
            };
            if fetch.await.is_some() {
                delay = 30;
            }
        }
        tokio::time::sleep(Duration::from_secs(delay)).await;
    }
}
