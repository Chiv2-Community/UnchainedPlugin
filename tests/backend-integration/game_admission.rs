#[path = "../../unchained-plugin/src/unchained/features/server_browser/admission.rs"]
mod admission;
#[path = "../../unchained-plugin/src/unchained/features/server_browser/join_options.rs"]
mod join_options;
#[path = "../../unchained-plugin/src/unchained/features/server_browser/join_protocol.rs"]
mod join_protocol;

use admission::HostAdmissions;
use admission_sdk::admission::AdmissionError;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const ISSUER: &str = "https://browser.example";
const SERVER: &str = "18e532b1-6733-4b5a-9ffb-1cd7838bc7e4";

#[test]
fn pause_expiry_and_renewal_preserve_the_same_replay_cache() {
    let admissions = HostAdmissions::default();
    assert!(admissions.verifier_for_refresh().is_none());
    assert_eq!(admissions.consume("bad"), Err(AdmissionError::KeysUnavailable));
    admissions
        .publish(ISSUER, Some(SERVER), Some(Instant::now() + Duration::from_secs(60)))
        .unwrap();
    let original = admissions.verifier_for_refresh().unwrap();
    assert_eq!(admissions.consume("bad"), Err(AdmissionError::Rejected));
    admissions.pause();
    assert_eq!(admissions.consume("bad"), Err(AdmissionError::KeysUnavailable));
    admissions.publish(ISSUER, Some(SERVER), None).unwrap();
    assert!(Arc::ptr_eq(&original, &admissions.verifier_for_refresh().unwrap()));
    admissions.publish(ISSUER, Some(SERVER), Some(Instant::now())).unwrap();
    assert_eq!(admissions.consume("bad"), Err(AdmissionError::KeysUnavailable));
    admissions
        .publish(ISSUER, Some(SERVER), Some(Instant::now() + Duration::from_secs(60)))
        .unwrap();
    assert!(Arc::ptr_eq(&original, &admissions.verifier_for_refresh().unwrap()));
    assert_eq!(admissions.consume("bad"), Err(AdmissionError::Rejected));
}

#[test]
fn a_new_registration_gets_a_separate_verifier_and_old_refreshes_cannot_replace_it() {
    let admissions = HostAdmissions::default();
    admissions.publish(ISSUER, Some(SERVER), None).unwrap();
    let old = admissions.verifier_for_refresh().unwrap();
    admissions
        .publish(ISSUER, Some("18e532b1-6733-4b5a-9ffb-1cd7838bc7e5"), None)
        .unwrap();
    let new = admissions.verifier_for_refresh().unwrap();
    assert!(!Arc::ptr_eq(&old, &new));
    old.replace_keys(admission_sdk::models::JwksResponse::new(vec![]))
        .unwrap();
    assert!(Arc::ptr_eq(&new, &admissions.verifier_for_refresh().unwrap()));
    admissions.publish(ISSUER, None, None).unwrap();
    assert!(admissions.verifier_for_refresh().is_none());
    assert_eq!(admissions.consume("bad"), Err(AdmissionError::KeysUnavailable));
}

#[test]
fn signed_admission_requires_matching_account_and_is_consumed_once() {
    use admission_sdk::models::{Jwk, JwksResponse};
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    use rsa::{pkcs1::EncodeRsaPrivateKey, rand_core::OsRng, traits::PublicKeyParts, RsaPrivateKey};
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    let state = HostAdmissions::default();
    state
        .publish(ISSUER, Some(SERVER), Some(Instant::now() + Duration::from_secs(60)))
        .unwrap();
    let key = RsaPrivateKey::new(&mut OsRng, 2048).unwrap();
    let public_key = Jwk::new(
        "RSA".into(),
        "RS256".into(),
        "sig".into(),
        "fixture".into(),
        URL_SAFE_NO_PAD.encode(key.n().to_bytes_be()),
        URL_SAFE_NO_PAD.encode(key.e().to_bytes_be()),
    );
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("fixture".into());
    header.typ = Some("unchained-game-join+jwt".into());
    let fixture = |jti| {
        encode(&header, &json!({"iss": ISSUER, "aud": format!("urn:unchained:server:{SERVER}"), "sub": "ABC", "purpose":"unchained.game-join", "version":2, "iat":now, "nbf":now, "exp":now + 60, "jti":jti}), &EncodingKey::from_rsa_der(key.to_pkcs1_der().unwrap().as_bytes())).unwrap()
    };
    let ticket = fixture("18e532b1-6733-4b5a-9ffb-1cd7838bc7e5");
    let options = format!("?PlayFabId=ABC?UnofficialTicket={ticket}");
    assert!(state.verify_options(&options).is_err());
    state
        .publish_registration(
            ISSUER,
            SERVER,
            Instant::now() + Duration::from_secs(60),
            JwksResponse::new(vec![public_key]),
        )
        .unwrap();
    assert_eq!(state.verify_options(&options).unwrap().sub, "ABC");
    assert_eq!(state.verify_options(&options).unwrap().sub, "ABC");
    assert!(state
        .verify_options(&format!("?PlayFabId=DEF?UnofficialTicket={ticket}"))
        .is_err());
    state.pause();
    assert_eq!(state.verify_options(&options), Err(AdmissionError::KeysUnavailable));
    state
        .publish(ISSUER, Some(SERVER), Some(Instant::now() + Duration::from_secs(60)))
        .unwrap();
    assert_eq!(state.consume(&ticket).unwrap().sub, "ABC");
    assert_eq!(state.verify_options(&options), Err(AdmissionError::Replay));
    assert_eq!(state.consume(&ticket), Err(AdmissionError::Replay));
    let other = fixture("18e532b1-6733-4b5a-9ffb-1cd7838bc7e6");
    assert!(state.verify_options(&format!("?PlayFabId=DEF?UnofficialTicket={other}")).is_err());
    // A mismatched claimed ID must not burn an otherwise valid admission.
    assert_eq!(state.verify_options(&format!("?PlayFabId=ABC?UnofficialTicket={other}")).unwrap().sub, "ABC");
    assert_eq!(state.consume(&other).unwrap().sub, "ABC");
    let original = state.verifier_for_refresh().unwrap();
    state
        .publish_registration(
            ISSUER,
            SERVER,
            Instant::now() + Duration::from_secs(60),
            JwksResponse::new(vec![]),
        )
        .unwrap();
    assert!(Arc::ptr_eq(&original, &state.verifier_for_refresh().unwrap()));
    assert_eq!(state.verify_options(&options), Err(AdmissionError::KeysUnavailable));
}
