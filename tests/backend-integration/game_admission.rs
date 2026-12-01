#[path = "../../unchained-plugin/src/unchained/features/server_browser/join_options.rs"]
mod join_options;
#[path = "../../unchained-plugin/src/unchained/features/server_browser/limits.rs"]
pub mod limits;

use server_browser_client_sdk::{admission::AdmissionError, admission_lease::AdmissionLease};

#[test]
fn login_account_must_match_and_admission_consumes_once() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    use rsa::{pkcs1::EncodeRsaPrivateKey, rand_core::OsRng, traits::PublicKeyParts, RsaPrivateKey};
    use serde_json::json;
    use server_browser_client_sdk::models::{Jwk, JwksResponse};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const ISSUER: &str = "https://browser.example";
    const SERVER: &str = "18e532b1-6733-4b5a-9ffb-1cd7838bc7e4";
    let state = AdmissionLease::default();
    let key = RsaPrivateKey::new(&mut OsRng, 2048).unwrap();
    let public = Jwk::new(
        "RSA".into(),
        "RS256".into(),
        "sig".into(),
        "fixture".into(),
        URL_SAFE_NO_PAD.encode(key.n().to_bytes_be()),
        URL_SAFE_NO_PAD.encode(key.e().to_bytes_be()),
    );
    state
        .publish(
            ISSUER,
            Some(SERVER),
            Some(Instant::now() + Duration::from_secs(60)),
            Some(JwksResponse::new(vec![public])),
        )
        .unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("fixture".into());
    header.typ = Some("unchained-game-join+jwt".into());
    let sign = |jti: &str| {
        encode(
            &header,
            &json!({"iss": ISSUER, "aud": format!("urn:unchained:server:{SERVER}"),
        "sub":"ABC","purpose":"unchained.game-join","version":2,"iat":now,"nbf":now,"exp":now+60,
        "jti":jti}),
            &EncodingKey::from_rsa_der(key.to_pkcs1_der().unwrap().as_bytes()),
        )
        .unwrap()
    };
    let mismatched = sign("18e532b1-6733-4b5a-9ffb-1cd7838bc7e6");
    let ticket = sign("18e532b1-6733-4b5a-9ffb-1cd7838bc7e5");
    assert_eq!(
        join_options::verify(&state, "DEF", &ticket),
        Err(AdmissionError::Rejected)
    );
    assert_eq!(join_options::verify(&state, "", &ticket), Err(AdmissionError::Rejected));
    assert_eq!(join_options::verify(&state, "ABC", ""), Err(AdmissionError::Rejected));
    assert_eq!(join_options::verify(&state, "ABC", &ticket).unwrap().sub, "ABC");
    assert_eq!(join_options::verify(&state, "ABC", &ticket).unwrap().sub, "ABC");
    assert_eq!(
        join_options::consume(&state, "DEF", &mismatched),
        Err(AdmissionError::Rejected)
    );
    assert_eq!(
        join_options::consume(&state, "ABC", &mismatched),
        Err(AdmissionError::Replay)
    );
    assert_eq!(join_options::consume(&state, "ABC", &ticket).unwrap().sub, "ABC");
    assert_eq!(
        join_options::consume(&state, "ABC", &ticket),
        Err(AdmissionError::Replay)
    );
}
