//! Manual refresh uses the same verifier as the SDK's periodic refresh.
use crate::unchained::{features::server_browser::http, tools::hook_globals::globals};
use server_browser_client_sdk::admission::AdmissionError;

pub(crate) async fn refresh() -> Result<usize, AdmissionError> {
    let verifier = {
        let registration = globals().registration.lock().map_err(|_| AdmissionError::KeysUnavailable)?;
        registration
            .as_ref()
            .ok_or(AdmissionError::KeysUnavailable)?
            .admissions()?
            .verifier_for_refresh()
            .ok_or(AdmissionError::KeysUnavailable)?
    };
    Ok(verifier.refresh_keys(&http::client().configuration().client).await?.keys.len())
}
