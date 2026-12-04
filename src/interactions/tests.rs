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
const AUTOCOMPLETE: &[u8] = br#"{
    "type":4,"id":"20","application_id":"42",
    "data":{"type":1,"id":"21","name":"find","options":[
        {"type":1,"name":"tag","options":[{"type":3,"name":"topic","value":"ru","focused":true}]}
    ]}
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

#[test]
fn dispatcher_routes_signed_requests_by_id_and_checks_autocomplete_replies() {
    let (keys, _) = fixture();
    let app = Application::new(ApplicationId::new(42).unwrap())
        .with_interaction_public_key(InteractionPublicKey::from_bytes(*keys.pk));
    let mut dispatcher = CommandDispatcher::new(&app).unwrap();
    let id = CommandId::new(21).unwrap();
    dispatcher
        .register(id, |_| CommandMessage::new("Right ID"))
        .unwrap();
    assert_eq!(
        dispatcher.register(id, |_| CommandMessage::new("Duplicate")),
        Err(InteractionError::DuplicateHandler)
    );
    dispatcher
        .register_autocomplete(id, |input| {
            assert_eq!(input.focused_option().name, "topic");
            assert_eq!(input.focused_option().value, Some(json!("ru")));
            Ok(vec![CommandChoice::text("Rust", "rust").unwrap()])
        })
        .unwrap();
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string();
    let dispatch =
        |body: &[u8]| dispatcher.dispatch(&sign(&keys, &timestamp, body), &timestamp, body);
    assert_eq!(dispatch(PING), Ok(InteractionResponse::Pong));
    assert_eq!(
        dispatch(COMMAND),
        Ok(InteractionResponse::Message(
            CommandMessage::new("Right ID").unwrap()
        ))
    );
    assert_eq!(
        serde_json::to_value(dispatch(AUTOCOMPLETE).unwrap()).unwrap(),
        json!({
            "type":8,"data":{"choices":[{"name":"Rust","value":"rust"}]}
        })
    );
    assert_eq!(
        dispatcher.dispatch(&sign(&keys, &timestamp, COMMAND), &timestamp, AUTOCOMPLETE),
        Err(InteractionError::InvalidSignature)
    );
    let other_command = std::str::from_utf8(COMMAND)
        .unwrap()
        .replace(r#""21""#, r#""22""#);
    assert_eq!(
        dispatch(other_command.as_bytes()),
        Err(InteractionError::HandlerNotFound)
    );
}

#[test]
fn autocomplete_requires_one_typed_focus_and_at_most_25_matching_choices() {
    let (keys, verifier) = fixture();
    let verify = |body: &[u8]| {
        verify_at(
            &verifier,
            &sign(&keys, TIMESTAMP, body),
            TIMESTAMP,
            body,
            NOW,
        )
    };
    let Ok(Interaction::Autocomplete(input)) = verify(AUTOCOMPLETE) else {
        panic!("expected verified autocomplete");
    };
    assert_eq!(
        input.respond(vec![CommandChoice::integer("One", 1).unwrap()]),
        Err(InteractionError::InvalidChoices)
    );
    assert_eq!(
        input.respond(vec![CommandChoice::text("Rust", "rust").unwrap(); 26]),
        Err(InteractionError::InvalidChoices)
    );
    assert!(input.respond(Vec::new()).is_ok());
    let body = std::str::from_utf8(AUTOCOMPLETE).unwrap();
    for malformed in [
        body.replace(r#","focused":true"#, ""),
        body.replace(r#""value":"ru""#, r#""value":1"#),
        body.replace(
            r#""focused":true}"#,
            r#""focused":true},{"type":3,"name":"extra","value":"x","focused":true}"#,
        ),
    ] {
        assert_eq!(
            verify(malformed.as_bytes()),
            Err(InteractionError::InvalidPayload)
        );
    }
}
