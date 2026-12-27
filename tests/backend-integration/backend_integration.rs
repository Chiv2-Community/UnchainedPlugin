//! Exercise the plugin against the normal C2ServerBrowserBackend container.
#[path = "../../unchained-plugin/src/unchained/features/server_browser/http.rs"]
mod http;
mod support;
use crate as unchained;
#[path = "../../unchained-plugin/src/unchained/features/mod_metadata.rs"]
pub mod features;
#[allow(dead_code)]
#[path = "../../unchained-plugin/src/unchained/features/server_browser/server_metadata.rs"]
mod server_metadata;

#[test]
fn registered_host_accepts_client_admissions_once() {
    use server_browser_client_sdk::{
        admission::AdmissionError, admission_lease::AdmissionLease, Event, Policy, Registration,
    };
    use std::sync::Arc;
    let (_backend, issuer) = support::backend();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let request = server_metadata::ServerStatus {
        name: "plugin integration".into(),
        description: String::new(),
        password_protected: false,
        current_map: "FFA_Courtyard".into(),
        player_count: 0,
        max_players: 32,
        all_mods: vec![],
        active_mods: vec![],
    }
    .registration_request(
        server_metadata::ports(None, 27917, 27918, 27919),
        Some("127.0.0.1".into()),
        false,
    );
    let state = Arc::new(AdmissionLease::default());
    let mut registration = Registration::new_with_admissions(
        http::transport(&issuer, None).unwrap(),
        request,
        Policy::default(),
        Arc::clone(&state),
    )
    .unwrap();
    assert!(matches!(
        runtime.block_on(registration.poll()).unwrap(),
        Event::Registered { .. }
    ));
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
}
