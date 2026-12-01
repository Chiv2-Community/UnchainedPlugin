//! Exercise the plugin against the normal C2ServerBrowserBackend container.
#[path = "../../unchained-plugin/src/unchained/features/server_browser/admission.rs"]
mod admission;
#[path = "../../unchained-plugin/src/unchained/features/server_browser/admission_transport.rs"]
mod admission_transport;
#[path = "../../unchained-plugin/src/unchained/features/server_browser/http.rs"]
mod http;
#[path = "../../unchained-plugin/src/unchained/features/server_browser/join_options.rs"]
mod join_options;
mod support;
use server_browser_client::{apis::api_v1_api as api, models::IpListRequest};

#[test_case::test_case(false; "allowed")]
#[test_case::test_case(true; "banned")]
fn native_ban_bridge_against_backend(banned: bool) {
    let (_container, url) = support::backend();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let client = server_browser_client_sdk::HttpTransport::new(&url, None).unwrap();
    if banned {
        runtime.block_on(async {
            api::add_to_ban_list(
                client.configuration(),
                "container-test-admin",
                IpListRequest {
                    banned_ips: Some(vec!["127.0.0.1".into()]),
                    verified_ips: None,
                },
            )
            .await
            .unwrap_or_else(|_| panic!("ban setup failed"));
        });
    }
    assert_eq!(
        http::check_banned_sync(&client, "127.0.0.1", runtime.handle()),
        Some(banned)
    );
}

#[test]
fn backend_restart_replaces_signing_keys_and_registrations() {
    use admission::HostAdmissions;
    use admission_sdk::admission::AdmissionError;
    use admission_sdk::admission::AdmissionVerifier;
    use admission_transport::ObservedTransport;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use serde_json::{json, Value};
    use server_browser_client_sdk::{Event, HttpTransport, RegistrationTransport};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    let (container, issuer) = support::backend();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let request = json!({
        "ports": {"game": 27917, "a2s": 27919, "ping": 27918},
        "name": "restart integration", "description": "", "current_map": "FFA_Courtyard",
        "player_count": 0, "max_players": 32,
    });
    let state = Arc::new(HostAdmissions::default());
    let transport = ObservedTransport::new(HttpTransport::new(&issuer, None).unwrap(), Some(Arc::clone(&state)));
    let register = || {
        runtime
            .block_on(transport.register(serde_json::from_value(request.clone()).unwrap()))
            .unwrap()
    };
    let probe = |kid: &str| {
        format!(
            "{}.e30.AA",
            URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&json!({"alg":"RS256","typ":"unchained-game-join+jwt","kid":kid})).unwrap())
        )
    };
    let first = register();
    assert_eq!(state.consume(&probe("unknown")), Err(AdmissionError::KeysUnavailable));
    transport.observe(&Event::Registered {
        server_id: first.server.unique_id.clone(),
    });
    let old = AdmissionVerifier::new(&issuer, &first.server.unique_id).unwrap();
    let first_keys = runtime.block_on(old.refresh_keys(&client)).unwrap();
    assert_eq!(first_keys.keys.len(), 1);
    assert_eq!(
        state.consume(&probe(&first_keys.keys[0].kid)),
        Err(AdmissionError::Rejected)
    );
    assert!(state
        .verify_options(&format!(
            "?PlayFabId=ABC?UnofficialTicket={}",
            probe(&first_keys.keys[0].kid)
        ))
        .is_err());
    assert!(state.verify_options("?invalid").is_err());
    container.stop().unwrap();
    container.start().unwrap();
    let second_keys = runtime.block_on(async {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(keys) = old.refresh_keys(&client).await {
                break keys;
            }
            assert!(Instant::now() < deadline, "normal backend did not restart");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    assert_eq!(second_keys.keys.len(), 1);
    assert_ne!(first_keys.keys[0].kid, second_keys.keys[0].kid);
    assert_ne!(first_keys.keys[0].n, second_keys.keys[0].n);
    assert_eq!(
        state.consume(&probe(&second_keys.keys[0].kid)),
        Err(AdmissionError::KeysUnavailable)
    );
    runtime.block_on(async {
        let updated = async {
            let deadline = Instant::now() + Duration::from_secs(10);
            while state.consume(&probe(&second_keys.keys[0].kid)) != Err(AdmissionError::Rejected) {
                assert!(Instant::now() < deadline, "periodic SDK JWKS refresh did not run");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            _ = admission_transport::refresh_keys(&transport) => panic!("refresh worker stopped"),
            _ = updated => {}
        }
    });
    let listing: Value = runtime.block_on(async {
        client
            .get(format!("{issuer}/api/v1/servers"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    });
    assert_eq!(listing, json!({"servers": []}));
    transport.observe(&Event::RegistrationLost);
    let second = register();
    assert_ne!(first.server.unique_id, second.server.unique_id);
    transport.observe(&Event::Registered {
        server_id: second.server.unique_id.clone(),
    });
    assert_eq!(
        state.consume(&probe(&second_keys.keys[0].kid)),
        Err(AdmissionError::Rejected)
    );
    let fresh = AdmissionVerifier::new(&issuer, &second.server.unique_id).unwrap();
    assert_eq!(runtime.block_on(fresh.refresh_keys(&client)).unwrap(), second_keys);
}
