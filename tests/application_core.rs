use talos::{Application, ApplicationId, BotToken, Error, InteractionPublicKey, Snowflake};

#[test]
fn snowflakes_preserve_all_bits_and_use_decimal_wire_strings() {
    let id = Snowflake::new(u64::MAX).unwrap();
    let wire = "\"18446744073709551615\"";
    assert_eq!(serde_json::to_string(&id).unwrap(), wire);
    assert_eq!(serde_json::from_str::<Snowflake>(wire).unwrap(), id);
    assert_eq!(
        serde_json::from_str::<Snowflake>("18446744073709551615").unwrap(),
        id
    );
    assert_eq!(Snowflake::new(1).unwrap().timestamp_ms(), 1_420_070_400_000);
    assert_eq!(format!("{}1", "0".repeat(50)).parse(), Snowflake::new(1));
    assert_eq!(
        Snowflake::new((123 << 22) | 7).unwrap().timestamp_ms(),
        1_420_070_400_123
    );
}

#[test]
fn invalid_ids_are_rejected_at_construction_and_wire_boundaries() {
    assert_eq!(Snowflake::new(0), Err(Error::InvalidSnowflake));
    for value in [
        "",
        "0",
        "-1",
        "+1",
        " 1",
        "1 ",
        "1.0",
        "1+2",
        "1２",
        "18446744073709551616",
        "１２",
    ] {
        assert_eq!(value.parse::<Snowflake>(), Err(Error::InvalidSnowflake));
    }
    for wire in [
        "0",
        "-1",
        "1.0",
        "1e3",
        "true",
        "null",
        "[]",
        "{}",
        "\"0\"",
        "\"+1\"",
        "18446744073709551616",
    ] {
        assert!(
            serde_json::from_str::<ApplicationId>(wire).is_err(),
            "{wire}"
        );
    }
}

#[test]
fn typed_ids_use_the_validated_wire_representation() {
    let id = ApplicationId::new(123).unwrap();
    assert_eq!(id.get(), 123);
    assert_eq!(id.snowflake().get(), 123);
    assert_eq!(serde_json::to_string(&id).unwrap(), "\"123\"");
    assert_eq!(
        serde_json::from_str::<ApplicationId>("\"123\"").unwrap(),
        id
    );
    assert_eq!(serde_json::from_str::<ApplicationId>("123").unwrap(), id);
}

#[test]
fn application_identity_fails_closed_without_requiring_a_bot() {
    let expected = ApplicationId::new(42).unwrap();
    let actual = ApplicationId::new(43).unwrap();
    let app = Application::new(expected);
    assert_eq!(app.id(), expected);
    assert_eq!(app.interaction_public_key(), None);
    assert_eq!(app.ensure_identity(expected), Ok(()));
    assert_eq!(
        app.ensure_identity(actual),
        Err(Error::ApplicationMismatch { expected, actual })
    );
}

#[test]
fn public_key_decoding_accepts_hex_and_rejects_malformed_input() {
    let key: InteractionPublicKey = "aB".repeat(32).parse().unwrap();
    assert_eq!(key.as_bytes(), &[0xab; 32]);
    let app = Application::new(ApplicationId::new(42).unwrap()).with_interaction_public_key(key);
    assert_eq!(app.interaction_public_key(), Some(&key));
    for value in [
        "a".repeat(63),
        "a".repeat(65),
        "zz".repeat(32),
        "é".repeat(32),
    ] {
        assert_eq!(
            value.parse::<InteractionPublicKey>(),
            Err(Error::InvalidPublicKey)
        );
    }
}

#[test]
fn credentials_are_redacted_and_header_unsafe_values_are_rejected() {
    let fake = "fixture.not-a-real-token";
    let token = BotToken::new(fake.to_owned()).unwrap();
    assert_eq!(token.expose_secret(), fake);
    assert_eq!(format!("{token:?}"), "BotToken([REDACTED])");
    for value in [
        "",
        "fixture secret",
        "fixture\r\nsecret",
        "fixture\0secret",
        "é",
    ] {
        let error = BotToken::new(value.to_owned()).unwrap_err();
        assert_eq!(error, Error::InvalidBotToken);
        assert!(!error.to_string().contains("fixture"));
    }
}
