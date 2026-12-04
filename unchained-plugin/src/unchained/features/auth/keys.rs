//! Issuer trust is process-wide. Registration only selects the admission audience.
use crate::unchained::{features::server_browser::http, tools::hook_globals::cli_args};
use server_browser_client_sdk::admission::{AdmissionError, IssuerKeys};
use std::{sync::{Arc, LazyLock}, time::Duration};
use tokio_util::sync::CancellationToken;

static STOP: LazyLock<CancellationToken> = LazyLock::new(CancellationToken::new);

pub(crate) fn store() -> Arc<IssuerKeys> {
    static KEYS: LazyLock<Arc<IssuerKeys>> = LazyLock::new(|| {
        Arc::new(IssuerKeys::new(&cli_args().server_browser_backend).expect("validated admission issuer"))
    });
    Arc::clone(&KEYS)
}

pub(crate) async fn refresh() -> Result<usize, AdmissionError> {
    Ok(store().refresh(&http::client().configuration().client).await?.keys.len())
}

pub(crate) async fn maintain() {
    loop {
        let result = tokio::select! {
            biased;
            () = STOP.cancelled() => return,
            result = refresh() => result,
        };
        if result.is_err() {
            swarn!("Could not refresh admission signing keys");
        }
        if !cli_args().is_server() {
            return;
        }
        let delay = if result.is_ok() { 30 } else { 2 };
        tokio::select! {
            () = STOP.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(delay)) => {}
        }
    }
}

pub(crate) fn shutdown() {
    STOP.cancel();
}
