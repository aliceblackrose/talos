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

#[test]
fn dispatches_signed_context_menus_and_binds_message_targets_to_the_channel() {
    let (keys, _) = fixture();
    let app = Application::new(ApplicationId::new(42).unwrap())
        .with_interaction_public_key(InteractionPublicKey::from_bytes(*keys.pk));
    let mut dispatcher = CommandDispatcher::new(&app).unwrap();
    dispatcher
        .register_context_menu(CommandId::new(21).unwrap(), |invocation| {
            assert_eq!(invocation.context.user_id.get(), 25);
            let content = match invocation.target {
                ContextTarget::User(user) => format!("User {user}"),
                ContextTarget::Message {
                    channel_id,
                    message_id,
                } => format!("Channel {channel_id}, message {message_id}"),
            };
            Ok(CommandResponse::Message(CommandMessage::new(content)?))
        })
        .unwrap();
    let user = br#"{"type":2,"id":"20","application_id":"42","user":{"id":"25"},"data":{"type":2,"id":"21","name":"Inspect User","target_id":"26"}}"#;
    let message = r#"{"type":2,"id":"20","application_id":"42","member":{"user":{"id":"25"}},"channel":{"id":"19"},
        "data":{"type":3,"id":"21","name":"Inspect Message","target_id":"26"}}"#;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string();
    let handle =
        |body: &[u8]| dispatcher.dispatch(&sign(&keys, &timestamp, body), &timestamp, body);
    assert_eq!(
        handle(user).unwrap(),
        InteractionResponse::Message(CommandMessage::new("User 26").unwrap())
    );
    assert_eq!(
        handle(message.as_bytes()).unwrap(),
        InteractionResponse::Message(CommandMessage::new("Channel 19, message 26").unwrap())
    );
    let conflicting = message.replace(
        r#""channel":{"id":"19"}"#,
        r#""channel":{"id":"19"},"channel_id":"22""#,
    );
    assert_eq!(
        handle(conflicting.as_bytes()),
        Err(InteractionError::InvalidPayload)
    );
}

#[test]
fn deferred_callbacks_use_the_discord_visibility_and_update_types() {
    for (callback, expected) in [
        (
            InteractionResponse::Deferred(DeferredVisibility::Public),
            json!({"type":5}),
        ),
        (
            InteractionResponse::Deferred(DeferredVisibility::Ephemeral),
            json!({"type":5,"data":{"flags":64}}),
        ),
        (InteractionResponse::DeferredUpdate, json!({"type":6})),
    ] {
        assert_eq!(serde_json::to_value(callback).unwrap(), expected);
    }
}

#[cfg(feature = "interaction-webhooks")]
#[test]
fn rejects_unsafe_or_expired_verified_interaction_tokens() {
    let (keys, verifier) = fixture();
    let snowflake = ((NOW * 1000 - 1_420_070_400_000) << 22).to_string();
    let body = std::str::from_utf8(COMMAND)
        .unwrap()
        .replace(r#""20""#, &format!(r#""{snowflake}""#));
    let now = UNIX_EPOCH + Duration::from_secs(NOW);
    let verify = |payload: &str| {
        verifier.verify_with_token_at(
            &sign(&keys, TIMESTAMP, payload.as_bytes()),
            TIMESTAMP,
            payload.as_bytes(),
            now,
        )
    };
    let token = verify(&body).unwrap().token.unwrap();
    assert!(token.expires_in() > Duration::from_secs(899));
    for bad_token in [
        "",
        "..",
        "../escape",
        "percent%2Fescape",
        "credential?query",
    ] {
        assert!(matches!(
            verify(&body.replace("fixture-only", bad_token)),
            Err(InteractionError::InvalidPayload)
        ));
    }
    assert!(matches!(
        verify(std::str::from_utf8(COMMAND).unwrap()),
        Err(InteractionError::ExpiredToken)
    ));
}

fn fixture() -> (KeyPair, InteractionVerifier) {
    let keys = KeyPair::from_seed(Seed::new([23; 32]));
    let app = Application::new(ApplicationId::new(42).unwrap())
        .with_interaction_public_key(InteractionPublicKey::from_bytes(*keys.pk));
    (keys, InteractionVerifier::new(&app).unwrap())
}

#[test]
fn verifies_nested_options_and_rejects_malformed_signed_invocations() {
    let (keys, verifier) = fixture();
    let verify = |options| {
        let body = serde_json::to_vec(&json!({
            "type": 2, "id": "20", "application_id": "42",
            "data": {"type": 1, "id": "21", "name": "show", "options": options}
        }))
        .unwrap();
        verify_at(
            &verifier,
            &sign(&keys, TIMESTAMP, &body),
            TIMESTAMP,
            &body,
            NOW,
        )
    };
    let Interaction::Command(command) = verify(json!([
        {"type": 2, "name": "group", "options": [
            {"type": 1, "name": "member", "options": [
                {"type": 6, "name": "user", "value": "18446744073709551615"},
                {"type": 4, "name": "limit", "value": 3}
            ]}
        ]}
    ]))
    .unwrap() else {
        panic!("expected a slash command");
    };
    assert_eq!(
        command.options[0].options[0].options[0].value,
        Some(json!("18446744073709551615"))
    );
    for options in [
        json!([{"type": 2, "name": "group", "options": []}]),
        json!([{"type": 1, "name": "branch", "value": "not a parameter"}]),
        json!([{"type": 5, "name": "flag", "value": "true"}]),
        json!([{"type": 4, "name": "count", "value": 9_007_199_254_740_992_i64}]),
        json!([{"type": 6, "name": "user", "value": "0"}]),
        json!([{"type": 3, "name": "query", "value": "q", "focused": true}]),
        json!([{"type": 3, "name": "q", "value": "one"}, {"type": 3, "name": "q", "value": "two"}]),
    ] {
        assert_eq!(verify(options), Err(InteractionError::InvalidPayload));
    }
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

#[test]
#[ignore = "manual release benchmark"]
fn perf_signed_interaction() {
    use std::hint::black_box;

    let (keys, verifier) = fixture();
    let signature = sign(&keys, TIMESTAMP, AUTOCOMPLETE);
    crate::benchmarks::measure("interaction/verify-nested-autocomplete", 64, || {
        for _ in 0..64 {
            black_box(
                verify_at(
                    &verifier,
                    black_box(&signature),
                    TIMESTAMP,
                    black_box(AUTOCOMPLETE),
                    NOW,
                )
                .unwrap(),
            );
        }
    });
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
            InteractionError::InvalidPayload,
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

#[test]
fn signed_command_button_and_modal_form_one_dispatched_workflow() {
    let (keys, _) = fixture();
    let app = Application::new(ApplicationId::new(42).unwrap())
        .with_interaction_public_key(InteractionPublicKey::from_bytes(*keys.pk));
    let mut dispatcher = CommandDispatcher::new(&app).unwrap();
    let button_id = CustomId::new("feedback.open").unwrap();
    let modal_id = CustomId::new("feedback.send").unwrap();
    let field_id = CustomId::new("feedback.text").unwrap();
    let button = Button::new(button_id.clone(), "Feedback", ButtonStyle::Primary).unwrap();
    let row = ActionRow::buttons(vec![button]).unwrap();
    dispatcher
        .register(CommandId::new(21).unwrap(), move |_| {
            CommandMessage::new("Send feedback")?.with_components(vec![row.clone()])
        })
        .unwrap();

    let field = ModalField::text(
        field_id.clone(),
        "What happened?",
        TextInputStyle::Paragraph,
    )
    .unwrap()
    .length_range(1, 300)
    .unwrap();
    let modal = Modal::new(modal_id.clone(), "Feedback", vec![field]).unwrap();
    dispatcher
        .register_component(button_id, move |input| {
            assert_eq!(input.context.guild_id.unwrap().get(), 42);
            assert_eq!(input.context.user_id.get(), 71);
            assert_eq!(input.context.message_id.unwrap().get(), 70);
            assert_eq!(input.action, ComponentAction::Button);
            Ok(ComponentResponse::Modal(modal.clone()))
        })
        .unwrap();
    dispatcher
        .register_modal(modal_id, move |submission| {
            assert_eq!(submission.context.user_id.get(), 71);
            assert_eq!(submission.text(&field_id), Some("Private fixture text"));
            assert!(!format!("{submission:?}").contains("Private fixture text"));
            Ok(CommandMessage::new("Thanks")?.ephemeral())
        })
        .unwrap();

    let button = br#"{"type":3,"id":"26","application_id":"42","guild_id":"42","member":{"user":{"id":"71"}},"message":{"id":"70"},
        "data":{"custom_id":"feedback.open","component_type":2}}"#;
    let modal = br#"{"type":5,"id":"27","application_id":"42","user":{"id":"71"},
        "data":{"custom_id":"feedback.send","components":[{"type":18,"component":{"type":4,"custom_id":"feedback.text","value":"Private fixture text"}}]}}"#;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string();
    let dispatch = |body: &[u8]| {
        serde_json::to_value(
            dispatcher
                .dispatch(&sign(&keys, &timestamp, body), &timestamp, body)
                .unwrap(),
        )
        .unwrap()
    };
    assert_eq!(
        dispatch(COMMAND)["data"]["components"],
        json!([{
            "type":1,"components":[{"type":2,"style":1,"label":"Feedback","custom_id":"feedback.open"}]
        }])
    );
    assert_eq!(
        dispatch(button),
        json!({"type":9,"data":{
            "custom_id":"feedback.send","title":"Feedback","components":[{"type":18,"label":"What happened?",
                "component":{"type":4,"style":2,"custom_id":"feedback.text","min_length":1,"max_length":300}}]
        }})
    );
    assert_eq!(
        dispatch(modal),
        json!({"type":4,"data":{"content":"Thanks","flags":64,"allowed_mentions":{"parse":[]}}})
    );
}

#[test]
fn selects_decode_their_values_and_can_clear_the_original_message_rows() {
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
    let selected =
        br#"{"type":3,"id":"26","application_id":"42","user":{"id":"71"},"message":{"id":"70"},
        "data":{"custom_id":"topic","component_type":3,"values":["rust"]}}"#;
    let Ok(Interaction::Component(input)) = verify(selected) else {
        panic!("expected a string select");
    };
    assert_eq!(
        input.action,
        ComponentAction::StringSelect(vec!["rust".into()])
    );
    let channel =
        br#"{"type":3,"id":"26","application_id":"42","user":{"id":"71"},"message":{"id":"70"},
        "data":{"custom_id":"topic","component_type":8,"values":["89"]}}"#;
    let Ok(Interaction::Component(input)) = verify(channel) else {
        panic!("expected an entity select");
    };
    assert_eq!(
        input.action,
        ComponentAction::EntitySelect {
            kind: EntitySelectKind::Channel,
            values: vec![crate::Snowflake::new(89).unwrap()],
        }
    );
    let menu = SelectMenu::strings(
        CustomId::new("topic").unwrap(),
        vec![SelectOption::new("Rust", "rust").unwrap()],
    )
    .unwrap()
    .selection_range(0, 1)
    .unwrap();
    assert_eq!(
        serde_json::to_value(ActionRow::select(menu)).unwrap(),
        json!({
            "type":1,"components":[{"type":3,"custom_id":"topic","options":[{"label":"Rust","value":"rust"}],"min_values":0,"max_values":1}]
        })
    );
    let reply =
        InteractionResponse::UpdateMessage(MessageUpdate::replace_components(Vec::new()).unwrap());
    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        json!({"type":7,"data":{"components":[],"allowed_mentions":{"parse":[]}}})
    );
}

#[test]
fn components_reject_duplicate_ids_and_inconsistent_signed_payloads() {
    let id = CustomId::new("same").unwrap();
    let button = Button::new(id.clone(), "Click", ButtonStyle::Primary).unwrap();
    assert_eq!(
        ActionRow::buttons(vec![button.clone(), button.clone()]),
        Err(InteractionError::InvalidComponent)
    );
    let row = ActionRow::buttons(vec![button]).unwrap();
    assert_eq!(
        CommandMessage::new("Pick")
            .unwrap()
            .with_components(vec![row.clone(), row]),
        Err(InteractionError::InvalidComponent)
    );
    let option = SelectOption::new("One", "one").unwrap();
    assert_eq!(
        SelectMenu::strings(id.clone(), vec![option.clone(), option]),
        Err(InteractionError::InvalidComponent)
    );
    let field = ModalField::text(id.clone(), "Field", TextInputStyle::Short).unwrap();
    assert_eq!(
        Modal::new(id, "Modal", vec![field.clone(), field]),
        Err(InteractionError::InvalidComponent)
    );
    let (keys, verifier) = fixture();
    for body in [
        r#"{"type":3,"id":"26","application_id":"42","user":{"id":"71"},"data":{"custom_id":"a","component_type":2}}"#,
        r#"{"type":3,"id":"26","application_id":"42","user":{"id":"71"},"member":{"user":{"id":"72"}},"message":{"id":"70"},"data":{"custom_id":"a","component_type":2}}"#,
        r#"{"type":3,"id":"26","application_id":"42","user":{"id":"71"},"message":{"id":"70"},"data":{"custom_id":"a","component_type":8,"values":["89","089"]}}"#,
        r#"{"type":5,"id":"27","application_id":"42","user":{"id":"71"},"data":{"custom_id":"m","components":[{"type":18,"component":{"type":4,"custom_id":"a","value":"one"}},{"type":1,"components":[{"type":4,"custom_id":"a","value":"two"}]}]}}"#,
    ] {
        assert_eq!(
            verify_at(
                &verifier,
                &sign(&keys, TIMESTAMP, body.as_bytes()),
                TIMESTAMP,
                body.as_bytes(),
                NOW
            ),
            Err(InteractionError::InvalidPayload)
        );
    }
}
