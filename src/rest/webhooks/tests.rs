use std::{
    fmt::Write as _,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ed25519_compact::{KeyPair, Seed};
use serde_json::{Value, json};

use super::*;
use crate::{
    InteractionPublicKey,
    interactions::{DeferredVisibility, InteractionVerifier},
};

fn application(id: u64) -> Application {
    Application::new(ApplicationId::new(id).unwrap())
}

fn token() -> InteractionToken {
    let keys = KeyPair::from_seed(Seed::new([62; 32]));
    let app =
        application(42).with_interaction_public_key(InteractionPublicKey::from_bytes(*keys.pk));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let id = (((now.as_millis() as u64) - 1_420_070_400_000) << 22).to_string();
    let data = json!({"type":2,"id":id,"application_id":"42","token":"credential-fixture",
        "data":{"type":1,"id":"14","name":"ping"}})
    .to_string();
    let timestamp = now.as_secs().to_string();
    let signature = keys.sk.sign(format!("{timestamp}{data}"), None);
    let signature = signature.iter().fold(String::new(), |mut encoded, byte| {
        write!(encoded, "{byte:02x}").unwrap();
        encoded
    });
    let verified = InteractionVerifier::new(&app)
        .unwrap()
        .verify_with_token(&signature, &timestamp, data.as_bytes())
        .unwrap();
    assert!(!format!("{verified:?}").contains("credential-fixture"));
    verified.token.unwrap()
}

struct Reply {
    line: &'static str,
    request: Option<Value>,
    status: &'static str,
    headers: &'static str,
    response: &'static str,
}

fn server(replies: Vec<Reply>) -> (InteractionWebhooks, thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let origin = format!("http://{}/api/v10", listener.local_addr().unwrap());
    let join = thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut io = BufReader::new(&mut stream);
            let mut line = String::new();
            assert_ne!(io.read_line(&mut line).unwrap(), 0);
            assert_eq!(line.trim_end(), reply.line);
            let mut length = 0;
            loop {
                line.clear();
                assert_ne!(io.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (header, value) = line.split_once(':').unwrap();
                assert!(!header.eq_ignore_ascii_case("authorization"));
                if header.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap();
                }
            }
            if let Some(expected) = reply.request {
                let mut bytes = vec![0; length];
                io.read_exact(&mut bytes).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
            } else {
                assert_eq!(length, 0);
            }
            write!(
                stream,
                "HTTP/1.1 {}\r\nConnection: close\r\nContent-Length: {}\r\n{}\r\n{}",
                reply.status,
                reply.response.len(),
                reply.headers,
                reply.response
            )
            .unwrap();
        }
    });
    (
        InteractionWebhooks::with_origin(ApplicationId::new(42).unwrap(), origin),
        join,
    )
}

const MESSAGE: &str =
    r#"{"id":"18","channel_id":"19","author":{"id":"20","username":"fixture"},"content":"done"}"#;

#[test]
fn deferred_message_finishes_before_followups_and_deletes() {
    let (client, server) = server(vec![
        Reply {
            line: "PATCH /api/v10/webhooks/42/credential-fixture/messages/@original HTTP/1.1",
            request: Some(json!({"content":"done","allowed_mentions":{"parse":[]}})),
            status: "200 OK",
            headers: "",
            response: MESSAGE,
        },
        Reply {
            line: "POST /api/v10/webhooks/42/credential-fixture HTTP/1.1",
            request: Some(json!({"content":"extra","flags":64,"allowed_mentions":{"parse":[]}})),
            status: "200 OK",
            headers: "",
            response: MESSAGE,
        },
        Reply {
            line: "GET /api/v10/webhooks/42/credential-fixture/messages/18 HTTP/1.1",
            request: None,
            status: "200 OK",
            headers: "",
            response: MESSAGE,
        },
        Reply {
            line: "DELETE /api/v10/webhooks/42/credential-fixture/messages/18 HTTP/1.1",
            request: None,
            status: "204 No Content",
            headers: "",
            response: "",
        },
        Reply {
            line: "DELETE /api/v10/webhooks/42/credential-fixture/messages/@original HTTP/1.1",
            request: None,
            status: "204 No Content",
            headers: "",
            response: "",
        },
    ]);
    let callback = InteractionResponse::Deferred(DeferredVisibility::Ephemeral);
    let mut session = client.after_callback(token(), &callback).unwrap();
    let followup = CommandMessage::new("extra").unwrap().ephemeral();
    assert!(matches!(
        session.create_followup(&followup),
        Err(WebhookError::OriginalPending)
    ));
    assert_eq!(
        session
            .edit_original(&MessageUpdate::new("done").unwrap())
            .unwrap()
            .content,
        "done"
    );
    let message = session.create_followup(&followup).unwrap();
    assert_eq!(session.followup(message.id).unwrap(), message);
    session.delete_followup(message.id).unwrap();
    session.delete_original().unwrap();
    server.join().unwrap();
}

#[test]
fn requests_check_application_and_followup_id_and_preserve_rate_limits() {
    let (client, server) = server(vec![
        Reply {
            line: "GET /api/v10/webhooks/42/credential-fixture/messages/19 HTTP/1.1",
            request: None,
            status: "200 OK",
            headers: "",
            response: MESSAGE,
        },
        Reply {
            line: "GET /api/v10/webhooks/42/credential-fixture/messages/@original HTTP/1.1",
            request: None,
            status: "429 Too Many Requests",
            headers: "Retry-After: 8\r\nX-RateLimit-Scope: shared\r\n",
            response: r#"{"retry_after":8}"#,
        },
    ]);
    let original = InteractionResponse::Message(CommandMessage::new("original").unwrap());
    assert!(matches!(
        InteractionWebhooks::new(&application(43)).after_callback(token(), &original),
        Err(WebhookError::ApplicationMismatch)
    ));
    let session = client.after_callback(token(), &original).unwrap();
    assert_eq!(
        session.followup(MessageId::new(19).unwrap()),
        Err(WebhookError::Rest(RestError::IdentityMismatch))
    );
    assert!(matches!(
        session.original(),
        Err(WebhookError::Rest(RestError::RateLimited { .. }))
    ));
    assert!(matches!(
        session.original(),
        Err(WebhookError::Rest(RestError::RateLimited { .. }))
    ));
    server.join().unwrap();
}
