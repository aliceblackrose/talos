use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread::{self, JoinHandle},
};

use serde_json::{Value, json};

use super::*;
use crate::{
    CommandId,
    commands::{CommandChoice, CommandOptionKind},
};

const TOKEN: &str = "bot-fixture.only";

struct Reply {
    request_line: &'static str,
    request_json: Option<Value>,
    status: &'static str,
    headers: &'static str,
    body: &'static str,
}

fn fixture(replies: Vec<Reply>) -> (RestClient, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/api/v10", listener.local_addr().unwrap());
    let client = RestClient::with_base(
        &Application::new(ApplicationId::new(42).unwrap()),
        BotToken::new(TOKEN.into()).unwrap(),
        base,
    )
    .unwrap();
    let server = thread::spawn(move || {
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            assert_eq!(line.trim_end(), reply.request_line);
            let mut auth = None;
            let mut content_length = 0;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.trim_end().split_once(':').unwrap();
                if name.eq_ignore_ascii_case("authorization") {
                    auth = Some(value.trim().to_owned());
                }
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = value.trim().parse().unwrap();
                }
            }
            assert_eq!(auth.as_deref(), Some("Bot bot-fixture.only"));
            if let Some(expected) = reply.request_json {
                let mut body = vec![0; content_length];
                reader.read_exact(&mut body).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
            } else {
                assert_eq!(content_length, 0);
            }
            write!(
                stream,
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n{}\r\n{}",
                reply.status, reply.body.len(), reply.headers, reply.body
            ).unwrap();
        }
    });
    (client, server)
}

#[test]
fn application_and_command_requests_use_api_v10_paths_and_typed_json() {
    let (client, server) = fixture(vec![
        Reply {
            request_line: "GET /api/v10/applications/@me HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"{"id":"42","name":"Talos test"}"#,
        },
        Reply {
            request_line: "POST /api/v10/applications/42/commands HTTP/1.1",
            request_json: Some(json!({"type":1,"name":"ping","description":"Replies with Pong"})),
            status: "201 Created",
            headers: "",
            body: r#"{"id":"80","application_id":"42","name":"ping","type":1,"description":"Replies with Pong"}"#,
        },
        Reply {
            request_line: "GET /api/v10/gateway/bot HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"{"url":"wss://gateway.discord.gg","shards":1,"session_start_limit":{"total":1000,"remaining":999,"reset_after":14400000,"max_concurrency":1}}"#,
        },
    ]);
    assert_eq!(client.current_application().unwrap().id.get(), 42);
    let command = ChatInputCommand::new("ping", "Replies with Pong").unwrap();
    assert_eq!(client.create_global_command(&command).unwrap().id.get(), 80);
    assert_eq!(
        client.gateway_bot().unwrap().session_start_limit.remaining,
        999
    );
    server.join().unwrap();
}

#[test]
fn guild_commands_support_create_list_read_update_and_delete() {
    const COMMAND: &str = r#"{"id":"80","guild_id":"10","application_id":"42","name":"find","type":1,"description":"Find a topic","options":[{"type":3,"name":"topic","description":"A topic","autocomplete":true}]}"#;
    let (client, server) = fixture(vec![
        Reply {
            request_line: "POST /api/v10/applications/42/guilds/10/commands HTTP/1.1",
            request_json: Some(json!({"type":1,"name":"find","description":"Find a topic",
                "options":[{"type":3,"name":"topic","description":"A topic","autocomplete":true}]})),
            status: "201 Created",
            headers: "",
            body: COMMAND,
        },
        Reply {
            request_line: "GET /api/v10/applications/42/guilds/10/commands HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"[{"id":"80","guild_id":"10","application_id":"42","name":"find","type":1,"description":"Find a topic"}]"#,
        },
        Reply {
            request_line: "GET /api/v10/applications/42/guilds/10/commands/80 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: COMMAND,
        },
        Reply {
            request_line: "PATCH /api/v10/applications/42/guilds/10/commands/80 HTTP/1.1",
            request_json: Some(
                json!({"name":"lookup","description":"Look up a topic","options":[]}),
            ),
            status: "200 OK",
            headers: "",
            body: r#"{"id":"80","guild_id":"10","application_id":"42","name":"lookup","type":1,"description":"Look up a topic"}"#,
        },
        Reply {
            request_line: "DELETE /api/v10/applications/42/guilds/10/commands/80 HTTP/1.1",
            request_json: None,
            status: "204 No Content",
            headers: "",
            body: "",
        },
    ]);
    let scope = CommandScope::Guild(GuildId::new(10).unwrap());
    let option = CommandOptionDefinition::new(CommandOptionKind::String, "topic", "A topic")
        .unwrap()
        .autocomplete()
        .unwrap();
    let definition = ChatInputCommand::new("find", "Find a topic")
        .unwrap()
        .with_options(vec![option])
        .unwrap();
    let command = client.create_command(scope, &definition).unwrap();
    assert!(command.options[0].autocomplete);
    assert_eq!(client.commands(scope).unwrap()[0].id, command.id);
    assert_eq!(client.command(scope, command.id), Ok(command.clone()));
    let renamed = ChatInputCommand::new("lookup", "Look up a topic").unwrap();
    assert_eq!(
        client
            .update_command(scope, command.id, &renamed)
            .unwrap()
            .name,
        "lookup"
    );
    assert_eq!(client.delete_command(scope, command.id), Ok(()));
    server.join().unwrap();
}

#[test]
fn command_management_requires_the_expected_scope_id_and_delete_status() {
    let (client, server) = fixture(vec![
        Reply {
            request_line: "GET /api/v10/applications/42/commands/80 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"{"id":"80","guild_id":"10","application_id":"42","name":"find","type":1,"description":"Find"}"#,
        },
        Reply {
            request_line: "PATCH /api/v10/applications/42/commands/80 HTTP/1.1",
            request_json: Some(json!({"name":"find","description":"Find","options":[]})),
            status: "200 OK",
            headers: "",
            body: r#"{"id":"81","application_id":"42","name":"find","type":1,"description":"Find"}"#,
        },
        Reply {
            request_line: "DELETE /api/v10/applications/42/commands/80 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: "",
        },
    ]);
    let id = CommandId::new(80).unwrap();
    assert_eq!(
        client.command(CommandScope::Global, id),
        Err(RestError::IdentityMismatch)
    );
    let definition = ChatInputCommand::new("find", "Find").unwrap();
    assert_eq!(
        client.update_command(CommandScope::Global, id, &definition),
        Err(RestError::IdentityMismatch)
    );
    assert_eq!(
        client.delete_command(CommandScope::Global, id),
        Err(RestError::InvalidResponse)
    );
    server.join().unwrap();
}

#[test]
fn command_definitions_enforce_nesting_choices_and_required_order() {
    let text = CommandOptionDefinition::new(CommandOptionKind::String, "topic", "A topic").unwrap();
    let required = CommandOptionDefinition::new(CommandOptionKind::Integer, "count", "Count")
        .unwrap()
        .required()
        .unwrap();
    let command = ChatInputCommand::new("find", "Find").unwrap();
    assert_eq!(
        command
            .clone()
            .with_options(vec![text.clone(), required.clone()]),
        Err(RestError::InvalidCommand)
    );
    assert_eq!(
        command
            .clone()
            .with_options(vec![text.clone(), text.clone()]),
        Err(RestError::InvalidCommand)
    );
    assert_eq!(
        text.clone()
            .with_choices(vec![CommandChoice::integer("One", 1).unwrap()]),
        Err(RestError::InvalidCommand)
    );
    assert_eq!(
        text.clone()
            .autocomplete()
            .unwrap()
            .with_choices(vec![CommandChoice::text("A", "a").unwrap()]),
        Err(RestError::InvalidCommand)
    );
    assert!(CommandChoice::integer("Too large", 1 << 53).is_err());
    assert!(CommandChoice::number("Nonfinite", f64::INFINITY).is_err());
    let subcommand = CommandOptionDefinition::new(CommandOptionKind::Subcommand, "tag", "By tag")
        .unwrap()
        .with_options(vec![required, text.clone()])
        .unwrap();
    let group =
        CommandOptionDefinition::new(CommandOptionKind::SubcommandGroup, "topics", "Topics")
            .unwrap();
    assert_eq!(
        group.clone().with_options(vec![text]),
        Err(RestError::InvalidCommand)
    );
    assert_eq!(
        command.clone().with_options(vec![group.clone()]),
        Err(RestError::InvalidCommand)
    );
    let definition = command
        .with_options(vec![group.with_options(vec![subcommand]).unwrap()])
        .unwrap();
    assert_eq!(
        serde_json::to_value(definition).unwrap()["options"][0]["options"][0]["options"][0]["required"],
        true
    );
}

#[test]
fn global_command_availability_uses_discord_numeric_contexts() {
    use crate::installation::{InstallationContext, InteractionSurface};

    let command = ChatInputCommand::new("ping", "Ping").unwrap();
    assert_eq!(
        command.clone().for_contexts(
            vec![InstallationContext::Guild],
            vec![InteractionSurface::PrivateChannel]
        ),
        Err(RestError::InvalidCommand)
    );
    let command = command
        .for_contexts(
            vec![InstallationContext::Guild, InstallationContext::User],
            vec![
                InteractionSurface::Guild,
                InteractionSurface::PrivateChannel,
            ],
        )
        .unwrap();
    let (client, server) = fixture(vec![Reply {
        request_line: "POST /api/v10/applications/42/commands HTTP/1.1",
        request_json: Some(
            json!({"type":1,"name":"ping","description":"Ping","integration_types":[0,1],"contexts":[0,2]}),
        ),
        status: "201 Created",
        headers: "",
        body: r#"{"id":"80","application_id":"42","name":"ping","type":1,"description":"Ping"}"#,
    }]);
    assert_eq!(
        client.create_command(CommandScope::Guild(GuildId::new(10).unwrap()), &command),
        Err(RestError::InvalidCommand)
    );
    assert_eq!(client.create_global_command(&command).unwrap().id.get(), 80);
    server.join().unwrap();
}

#[test]
fn resource_errors_and_redirects_do_not_include_discord_response_text() {
    let (client, server) = fixture(vec![
        Reply {
            request_line: "GET /api/v10/channels/10/messages/12 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"{"id":"12","channel_id":"11","author":{"id":"20","username":"bot"},"content":"fixture"}"#,
        },
        Reply {
            request_line: "GET /api/v10/guilds/11 HTTP/1.1",
            request_json: None,
            status: "403 Forbidden",
            headers: "",
            body: r#"{"code":50001,"message":"private fixture detail"}"#,
        },
        Reply {
            request_line: "GET /api/v10/users/12 HTTP/1.1",
            request_json: None,
            status: "302 Found",
            headers: "Location: /redirect\r\n",
            body: "",
        },
    ]);
    assert_eq!(
        client.message(ChannelId::new(10).unwrap(), MessageId::new(12).unwrap()),
        Err(RestError::IdentityMismatch)
    );
    let error = client.guild(GuildId::new(11).unwrap()).unwrap_err();
    assert_eq!(
        error,
        RestError::Http {
            status: 403,
            discord_code: Some(50001)
        }
    );
    assert!(!error.to_string().contains("private fixture detail"));
    assert!(matches!(
        client.user(UserId::new(12).unwrap()),
        Err(RestError::Http { status: 302, .. })
    ));
    server.join().unwrap();
}

#[test]
fn global_rate_limit_stops_later_calls_without_replaying_the_request() {
    let (client, server) = fixture(vec![Reply {
        request_line: "POST /api/v10/applications/42/commands HTTP/1.1",
        request_json: Some(json!({"type":1,"name":"ping","description":"Replies with Pong"})),
        status: "429 Too Many Requests",
        headers: "Retry-After: 5\r\n",
        body: r#"{"retry_after":6.5,"global":true}"#,
    }]);
    let command = ChatInputCommand::new("ping", "Replies with Pong").unwrap();
    assert_eq!(
        client.create_global_command(&command),
        Err(RestError::RateLimited {
            scope: RateLimitScope::Global,
            retry_after: Duration::from_millis(6500)
        })
    );
    server.join().unwrap();
    assert!(matches!(
        client.current_application(),
        Err(RestError::RateLimited {
            scope: RateLimitScope::Global,
            ..
        })
    ));
}

#[test]
fn concurrent_requests_on_one_client_fail_fast() {
    let (client, _) = fixture(Vec::new());
    let _guard = client.limits.lock().unwrap();
    assert_eq!(client.current_application(), Err(RestError::Busy));
}

#[test]
fn response_limits_are_distinct_from_json_errors() {
    let mut large =
        ureq::Body::builder().reader(std::io::repeat(b' ').take(MAX_RESPONSE_BYTES + 1));
    assert_eq!(
        decode_body::<Value>(&mut large),
        Err(RestError::BodyTooLarge)
    );

    let mut malformed = ureq::Body::builder().data(b"{".to_vec());
    assert_eq!(
        decode_body::<Value>(&mut malformed),
        Err(RestError::InvalidResponse)
    );
}
