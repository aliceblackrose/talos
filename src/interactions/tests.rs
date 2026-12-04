use ed25519_compact::{KeyPair, Seed};
use serde_json::json;

use super::*;
use crate::InteractionPublicKey;

const NOW: u64 = 1_800_000_000;
const TIMESTAMP: &str = "1800000000";
const PING: &[u8] = br#"{"type":1,"id":"19","application_id":"42"}"#;
const COMMAND: &[u8] = br#"{
    "type":2,"id":"20","application_id":"42","token":"fixture-only",
    "data":{"type":1,"id":"21","name":"ping","options":[{"type":3,"name":"text","value":"hi"}]}
}"#;

fn fixture() -> (KeyPair, InteractionVerifier) {
    let keys = KeyPair::from_seed(Seed::new([23; 32]));
    let app = Application::new(ApplicationId::new(42).unwrap())
        .with_interaction_public_key(InteractionPublicKey::from_bytes(*keys.pk));
    (keys, InteractionVerifier::new(&app).unwrap())
}

fn sign(keys: &KeyPair, timestamp: &str, body: &[u8]) -> String {
    let mut input = timestamp.as_bytes().to_vec();
    input.extend_from_slice(body);
    let signature = keys.sk.sign(input, None);
    use std::fmt::Write;
    signature.iter().fold(String::new(), |mut encoded, byte| {
        write!(&mut encoded, "{byte:02x}").unwrap();
        encoded
    })
}

fn verify_at(
    verifier: &InteractionVerifier,
    signature: &str,
    timestamp: &str,
    body: &[u8],
    now: u64,
) -> Result<Interaction, InteractionError> {
    verifier.verify_at(
        signature,
        timestamp,
        body,
        UNIX_EPOCH + Duration::from_secs(now),
    )
}

#[test]
fn verifies_raw_ping_and_serializes_pong() {
    let (keys, verifier) = fixture();
    let signature = sign(&keys, TIMESTAMP, PING);
    assert_eq!(
        verify_at(&verifier, &signature, TIMESTAMP, PING, NOW),
        Ok(Interaction::Ping)
    );
    assert_eq!(
        serde_json::to_value(InteractionResponse::Pong).unwrap(),
        json!({"type": 1})
    );
}

#[test]
fn verifies_slash_command_and_serializes_a_safe_ephemeral_reply() {
    let (keys, verifier) = fixture();
    let signature = sign(&keys, TIMESTAMP, COMMAND);
    let Ok(Interaction::Command(command)) =
        verify_at(&verifier, &signature, TIMESTAMP, COMMAND, NOW)
    else {
        panic!("expected a verified slash command");
    };
    assert_eq!(command.interaction_id.get(), 20);
    assert_eq!(command.command_id.get(), 21);
    assert_eq!(command.name, "ping");
    assert_eq!(command.options[0].value, Some(json!("hi")));
    assert!(!format!("{command:?}").contains("fixture-only"));

    let message = CommandMessage::new("Pong!").unwrap().ephemeral();
    assert_eq!(
        serde_json::to_value(InteractionResponse::Message(message)).unwrap(),
        json!({"type":4,"data":{"content":"Pong!","flags":64,"allowed_mentions":{"parse":[]}}})
    );
    assert_eq!(
        CommandMessage::new(""),
        Err(InteractionError::InvalidContent)
    );
    assert_eq!(
        CommandMessage::new("x".repeat(2001)),
        Err(InteractionError::InvalidContent)
    );
}

#[test]
fn rejects_modified_bytes_bad_signature_and_wrong_timestamps_before_decoding() {
    let (keys, verifier) = fixture();
    let signature = sign(&keys, TIMESTAMP, PING);
    for (signature, timestamp, body, now, expected) in [
        (
            signature.as_str(),
            TIMESTAMP,
            &b"not-json"[..],
            NOW,
            InteractionError::InvalidSignature,
        ),
        (
            "invalid",
            TIMESTAMP,
            PING,
            NOW,
            InteractionError::InvalidSignature,
        ),
        (
            &signature,
            "1800000001",
            PING,
            NOW,
            InteractionError::InvalidSignature,
        ),
        (
            &signature,
            " 1800000000",
            PING,
            NOW,
            InteractionError::InvalidSignature,
        ),
        (
            &signature,
            TIMESTAMP,
            PING,
            NOW - 301,
            InteractionError::ExpiredSignature,
        ),
        (
            &signature,
            TIMESTAMP,
            PING,
            NOW + 301,
            InteractionError::ExpiredSignature,
        ),
    ] {
        assert_eq!(
            verify_at(&verifier, signature, timestamp, body, now),
            Err(expected)
        );
        assert_eq!(expected.http_status(), 401);
    }
    assert_eq!(
        verify_at(
            &verifier,
            &signature,
            TIMESTAMP,
            &vec![0; MAX_BODY_BYTES + 1],
            NOW
        ),
        Err(InteractionError::BodyTooLarge)
    );
}

#[test]
fn authenticated_payloads_still_require_the_expected_application_and_shape() {
    let (keys, verifier) = fixture();
    for (body, expected) in [
        (
            r#"{"type":1,"application_id":"43"}"#,
            InteractionError::ApplicationMismatch,
        ),
        (r#"{"type":1}"#, InteractionError::InvalidPayload),
        (
            r#"{"type":2,"application_id":"42","data":{"id":"70","name":"ping","type":1}}"#,
            InteractionError::InvalidPayload,
        ),
        (
            r#"{"type":3,"application_id":"42"}"#,
            InteractionError::UnsupportedInteraction,
        ),
    ] {
        let bytes = body.as_bytes();
        let signature = sign(&keys, TIMESTAMP, bytes);
        assert_eq!(
            verify_at(&verifier, &signature, TIMESTAMP, bytes, NOW),
            Err(expected)
        );
    }
}

#[test]
fn invalid_verification_keys_are_rejected_at_startup() {
    let app = Application::new(ApplicationId::new(42).unwrap());
    assert!(matches!(
        InteractionVerifier::new(&app),
        Err(InteractionError::MissingKey)
    ));
    for key in [[0; 32], [0xff; 32]] {
        let app = app
            .clone()
            .with_interaction_public_key(InteractionPublicKey::from_bytes(key));
        assert!(matches!(
            InteractionVerifier::new(&app),
            Err(InteractionError::InvalidKey)
        ));
    }
}
