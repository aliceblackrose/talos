use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};

use super::*;

const REDIRECT: &str = "https://example.invalid/discord?source=talos";
const TOKEN: &str = r#"{"access_token":"fixture-access","refresh_token":"fixture-refresh","token_type":"Bearer","expires_in":3600,"scope":"identify"}"#;
const REFRESHED: &str = r#"{"access_token":"fixture-rotated","refresh_token":"fixture-new-refresh","token_type":"Bearer","expires_in":3600}"#;

fn application(id: u64) -> Application {
    Application::new(ApplicationId::new(id).unwrap())
}

fn read_request(
    stream: &mut TcpStream,
    method: &str,
) -> (HashMap<String, String>, HashMap<String, String>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
    assert_eq!(line.trim_end(), method);
    let mut headers = HashMap::new();
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.trim_end().split_once(':').unwrap();
        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
    let mut body = vec![
        0;
        headers
            .get("content-length")
            .map_or(0, |length| length.parse().unwrap())
    ];
    reader.read_exact(&mut body).unwrap();
    (
        headers,
        url::form_urlencoded::parse(&body).into_owned().collect(),
    )
}

fn reply(stream: &mut TcpStream, status: &str, body: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    ).unwrap();
}

#[test]
fn confidential_code_exchange_checks_pkce_and_can_read_and_refresh_the_grant() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/api/v10", listener.local_addr().unwrap());
    let secret = OAuthClientSecret::new("fixture-secret".into()).unwrap();
    assert_eq!(format!("{secret:?}"), "OAuthClientSecret([REDACTED])");
    let client = OAuthClient::with_base(
        &application(42),
        OAuthClientAuthentication::Confidential(secret),
        base,
    );
    let (url, pending) = client
        .authorize(
            REDIRECT,
            &[OAuthScope::Identify, OAuthScope::ApplicationCommands],
            Some(InstallationContext::User),
        )
        .unwrap();
    assert_eq!(url.host_str(), Some("discord.com"));
    let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["scope"], "identify applications.commands");
    assert_eq!(params["integration_type"], "1");
    assert_eq!(params["redirect_uri"], REDIRECT);
    assert!(!params.contains_key("code_verifier"));
    let state = params["state"].clone();
    let challenge = params["code_challenge"].clone();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (headers, form) = read_request(&mut stream, "POST /api/v10/oauth2/token HTTP/1.1");
        assert_eq!(headers["content-type"], "application/x-www-form-urlencoded");
        assert_eq!(form["client_id"], "42");
        assert_eq!(form["client_secret"], "fixture-secret");
        assert_eq!(form["grant_type"], "authorization_code");
        assert_eq!(form["code"], "fixture-code");
        assert_eq!(form["redirect_uri"], REDIRECT);
        assert_eq!(
            challenge,
            URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes()))
        );
        reply(&mut stream, "200 OK", TOKEN);

        let (mut stream, _) = listener.accept().unwrap();
        let (headers, form) = read_request(&mut stream, "GET /api/v10/users/@me HTTP/1.1");
        assert!(form.is_empty());
        assert_eq!(headers["authorization"], "Bearer fixture-access");
        reply(
            &mut stream,
            "200 OK",
            r#"{"id":"71","username":"fixture-user"}"#,
        );

        let (mut stream, _) = listener.accept().unwrap();
        let (_, form) = read_request(&mut stream, "POST /api/v10/oauth2/token HTTP/1.1");
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], "fixture-refresh");
        assert_eq!(form["client_secret"], "fixture-secret");
        assert!(!form.contains_key("code_verifier"));
        reply(&mut stream, "200 OK", REFRESHED);
    });

    let tokens = client
        .exchange(pending, "fixture-code", &state, ISSUER)
        .unwrap();
    assert_eq!(tokens.scopes(), &[OAuthScope::Identify]);
    assert!(!format!("{tokens:?}").contains("fixture-access"));
    assert_eq!(client.current_user(&tokens).unwrap().id.get(), 71);
    let replacement = client
        .refresh_saved(
            ApplicationId::new(42).unwrap(),
            tokens.expose_refresh_token(),
            tokens.scopes(),
        )
        .unwrap();
    assert_eq!(replacement.expose_access_token(), "fixture-rotated");
    assert_eq!(replacement.expose_refresh_token(), "fixture-new-refresh");
    assert_eq!(replacement.scopes(), &[OAuthScope::Identify]);
    assert!(!replacement.expires_in().is_zero());
    server.join().unwrap();
}

#[test]
fn rejects_callbacks_with_wrong_state_issuer_application_or_expiration() {
    let client = OAuthClient::with_base(
        &application(42),
        OAuthClientAuthentication::Public,
        "http://127.0.0.1:1".into(),
    );
    let other = OAuthClient::with_base(
        &application(43),
        OAuthClientAuthentication::Public,
        "http://127.0.0.1:1".into(),
    );
    let authorize = || {
        client
            .authorize(REDIRECT, &[OAuthScope::Identify], None)
            .unwrap()
            .1
    };
    assert!(matches!(
        client.refresh_saved(
            ApplicationId::new(43).unwrap(),
            "fixture-refresh",
            &[OAuthScope::Identify]
        ),
        Err(OAuthError::ApplicationMismatch)
    ));
    let pending = authorize();
    let state = pending.state.clone();
    assert!(matches!(
        other.exchange(pending, "fixture-code", &state, ISSUER),
        Err(OAuthError::ApplicationMismatch)
    ));
    let pending = authorize();
    let state = pending.state.clone();
    assert!(matches!(
        client.exchange(pending, "fixture-code", &state, "https://example.invalid"),
        Err(OAuthError::InvalidCallback)
    ));
    let mut pending = authorize();
    pending.issued -= STATE_TTL;
    let state = pending.state.clone();
    assert!(matches!(
        client.exchange(pending, "fixture-code", &state, ISSUER),
        Err(OAuthError::ExpiredAuthorization)
    ));
    assert!(matches!(
        client.exchange(authorize(), "fixture-code", "wrong-state", ISSUER),
        Err(OAuthError::InvalidCallback)
    ));
    for redirect in [
        "http://example.invalid/discord",
        "https://example.invalid/discord#fragment",
        "https://user@example.invalid/discord",
        "https://example.invalid/discord?%63ode=again",
        "https:example.invalid/discord",
        "https:///example.invalid/discord",
        r"https://\example.invalid/discord",
    ] {
        assert!(matches!(
            client.authorize(redirect, &[OAuthScope::Identify], None),
            Err(OAuthError::InvalidRedirect)
        ));
    }
    assert!(matches!(
        client.authorize(
            REDIRECT,
            &[OAuthScope::Identify],
            Some(InstallationContext::User)
        ),
        Err(OAuthError::InvalidScopes)
    ));
}

#[test]
fn rejects_malformed_and_unrequested_granted_scopes() {
    let requested = [OAuthScope::Identify];
    for granted in ["", " ", "identify identify", "identify guilds"] {
        assert_eq!(
            parse_granted_scopes(granted, &requested),
            Err(OAuthError::InvalidResponse)
        );
    }
    let null_scope = TOKEN.replace(r#""scope":"identify""#, r#""scope":null"#);
    assert!(serde_json::from_str::<TokenResponse>(&null_scope).is_err());
}

#[test]
fn public_clients_send_no_secret_and_provider_errors_omit_private_text() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let client = OAuthClient::with_base(
        &application(42),
        OAuthClientAuthentication::Public,
        format!("http://{}/api/v10", listener.local_addr().unwrap()),
    );
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (headers, form) = read_request(&mut stream, "POST /api/v10/oauth2/token HTTP/1.1");
        assert!(!headers.contains_key("authorization"));
        assert!(!form.contains_key("client_secret"));
        assert_eq!(form["client_id"], "42");
        assert_eq!(form["code_verifier"].len(), 43);
        reply(
            &mut stream,
            "400 Bad Request",
            r#"{"error":"invalid_grant","error_description":"private fixture text"}"#,
        );
    });
    let (_, pending) = client
        .authorize("http://127.0.0.1:3030/oauth", &[OAuthScope::Identify], None)
        .unwrap();
    let state = pending.state.clone();
    let result = client.exchange(pending, "fixture-code", &state, ISSUER);
    assert!(matches!(
        &result,
        Err(OAuthError::Http {
            status: 400,
            rejection: Some(OAuthRejection::InvalidGrant)
        })
    ));
    assert!(
        !result
            .unwrap_err()
            .to_string()
            .contains("private fixture text")
    );
    server.join().unwrap();
}
