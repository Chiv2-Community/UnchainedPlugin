//! Exercise the plugin against the normal C2ServerBrowserBackend container.
#[path = "../../unchained-plugin/src/unchained/features/server_browser/http.rs"]
mod http;
mod support;
use server_browser_client::{apis::api_v1_api as api, models::IpListRequest};

#[test_case::test_case(false; "allowed")]
#[test_case::test_case(true; "banned")]
fn native_ban_bridge_against_backend(banned: bool) {
    // Query a synthetic player address, distinct from the loopback API caller.
    let player_ip = "192.0.2.1";
    let (_container, url) = support::backend();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let client = server_browser_client_sdk::HttpTransport::new(&url, None).unwrap();
    if banned {
        runtime.block_on(async {
            api::add_to_ban_list(
                client.configuration(),
                "container-test-admin",
                IpListRequest {
                    banned_ips: Some(vec![player_ip.into()]),
                    verified_ips: None,
                },
            )
            .await
            .unwrap_or_else(|_| panic!("ban setup failed"));
        });
    }
    assert_eq!(
        http::check_banned_sync(&client, player_ip, runtime.handle()),
        Some(banned)
    );
}

#[test]
fn backend_restart_replaces_signing_keys_and_registrations() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::{Value, json};
    use server_browser_client_sdk::{Event, HttpTransport, Policy, Registration, RegistrationControl};
    use server_browser_client_sdk::{
        admission::{AdmissionError, AdmissionVerifier},
        admission_lease::AdmissionLease,
    };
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
        "local_ip_address": "127.0.0.1",
        "name": "restart integration", "description": "", "current_map": "FFA_Courtyard",
        "player_count": 0, "max_players": 32,
    });
    let state = Arc::new(AdmissionLease::default());
    let mut registration = Registration::new_with_admissions(
        HttpTransport::new(&issuer, None).unwrap(),
        serde_json::from_value(request.clone()).unwrap(),
        Policy {
            heartbeat_interval: Duration::from_millis(100),
            ..Policy::default()
        },
        Arc::clone(&state),
    )
    .unwrap();
    let probe = |kid: &str| {
        format!(
            "{}.e30.AA",
            URL_SAFE_NO_PAD
                .encode(serde_json::to_vec(&json!({"alg":"RS256","typ":"unchained-game-join+jwt","kid":kid})).unwrap())
        )
    };
    assert_eq!(state.consume(&probe("unknown")), Err(AdmissionError::KeysUnavailable));
    let first = runtime.block_on(registration.poll()).unwrap();
    let Event::Registered { server_id: first } = first else {
        panic!("registration failed");
    };
    let old = AdmissionVerifier::new(&issuer, &first).unwrap();
    for account in ["ABC123", "DEF456"] {
        let grant = runtime
            .block_on(server_browser_client_sdk::playfab::issue_with_session(
                &issuer,
                "127.0.0.1:27917".parse().unwrap(),
                account,
                || async { panic!("offline admission requested a player session") },
            ))
            .expect("offline challenge")
            .ticket
            .expect("signed ticket");
        assert_eq!(state.verify(&grant).unwrap().sub, account);
        assert_eq!(state.consume(&grant).unwrap().sub, account);
        assert_eq!(state.consume(&grant), Err(AdmissionError::Replay));
    }
    let first_keys = runtime.block_on(old.refresh_keys(&client)).unwrap();
    assert_eq!(first_keys.keys.len(), 1);
    assert_eq!(
        state.consume(&probe(&first_keys.keys[0].kid)),
        Err(AdmissionError::Rejected)
    );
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
    let control = RegistrationControl::default();
    let second = runtime.block_on(async {
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let driver = registration.run(&control, |event| {
            tx.send(event.clone()).unwrap();
        });
        tokio::pin!(driver);
        let observe = async {
            let deadline = tokio::time::sleep(Duration::from_secs(10));
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    event = events.recv() => if let Some(Event::Registered { server_id }) = event { break server_id; },
                    () = &mut deadline => panic!("SDK did not re-register after restart"),
                }
            }
        };
        tokio::select! {
            result = &mut driver => panic!("SDK driver stopped: {result:?}"),
            second = observe => {
                assert_eq!(state.consume(&probe(&second_keys.keys[0].kid)), Err(AdmissionError::Rejected));
                control.cancel();
                driver.await.unwrap();
                second
            }
        }
    });
    assert_ne!(first, second);
    assert_eq!(
        state.consume(&probe(&second_keys.keys[0].kid)),
        Err(AdmissionError::KeysUnavailable)
    );
    let fresh = AdmissionVerifier::new(&issuer, &second).unwrap();
    assert_eq!(runtime.block_on(fresh.refresh_keys(&client)).unwrap(), second_keys);
}
