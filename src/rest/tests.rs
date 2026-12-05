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

#[test]
fn context_menu_registration_omits_slash_fields_and_preserves_type_and_scope() {
    use crate::commands::ContextCommandKind;

    let (client, server) = fixture(vec![
        Reply {
            request_line: "POST /api/v10/applications/42/guilds/10/commands HTTP/1.1",
            request_json: Some(json!({"type":3,"name":"Inspect Message"})),
            status: "201 Created",
            headers: "",
            body: r#"{"id":"80","application_id":"42","guild_id":"10","name":"Inspect Message","type":3,"description":""}"#,
        },
        Reply {
            request_line: "GET /api/v10/applications/42/guilds/10/commands/80 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"{"id":"80","application_id":"42","guild_id":"10","name":"Inspect Message","type":3,"description":""}"#,
        },
        Reply {
            request_line: "PATCH /api/v10/applications/42/guilds/10/commands/80 HTTP/1.1",
            request_json: Some(json!({"name":"Read Message"})),
            status: "200 OK",
            headers: "",
            body: r#"{"id":"80","application_id":"42","guild_id":"10","name":"Read Message","type":3,"description":""}"#,
        },
    ]);
    let scope = CommandScope::Guild(GuildId::new(10).unwrap());
    let definition =
        ContextMenuCommand::new(ContextCommandKind::Message, "Inspect Message").unwrap();
    let registered = client.create_context_command(scope, &definition).unwrap();
    assert_eq!(registered.kind, 3);
    let renamed = ContextMenuCommand::new(ContextCommandKind::Message, "Read Message").unwrap();
    assert_eq!(
        client
            .update_context_command(scope, registered.id, &renamed)
            .unwrap()
            .name,
        "Read Message"
    );
    assert_eq!(
        ContextMenuCommand::new(ContextCommandKind::User, "\r\n"),
        Err(RestError::InvalidCommand)
    );
    server.join().unwrap();
}

#[test]
fn guild_role_management_preserves_permission_precision_and_targets() {
    use crate::RoleId;

    const ROLE: &str = r#"{"id":"18","name":"Reader","permissions":"18446744073709551616","position":1,"managed":false}"#;
    let (client, server) = fixture(vec![
        Reply {
            request_line: "POST /api/v10/guilds/10/roles HTTP/1.1",
            request_json: Some(json!({"name":"Reader","permissions":"18446744073709551616"})),
            status: "200 OK",
            headers: "",
            body: ROLE,
        },
        Reply {
            request_line: "GET /api/v10/guilds/10/roles HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"[{"id":"18","name":"Reader","permissions":"18446744073709551616","position":1,"managed":false}]"#,
        },
        Reply {
            request_line: "PATCH /api/v10/guilds/10/roles/18 HTTP/1.1",
            request_json: Some(json!({"name":"Guest","permissions":"0"})),
            status: "200 OK",
            headers: "",
            body: r#"{"id":"18","name":"Guest","permissions":"0","position":1,"managed":false}"#,
        },
        Reply {
            request_line: "DELETE /api/v10/guilds/10/roles/18 HTTP/1.1",
            request_json: None,
            status: "204 No Content",
            headers: "",
            body: "",
        },
    ]);
    let guild = GuildId::new(10).unwrap();
    let id = RoleId::new(18).unwrap();
    let bits = Permissions::try_from("018446744073709551616".to_owned()).unwrap();
    assert_eq!(bits.as_u64(), None);
    let role = client
        .create_guild_role(guild, &RoleDraft::new("Reader", bits.clone()).unwrap())
        .unwrap();
    assert_eq!(role.id, id);
    assert_eq!(role.permissions, bits);
    assert_eq!(client.guild_roles(guild).unwrap(), vec![role]);
    assert_eq!(
        client
            .edit_guild_role(
                guild,
                id,
                &RoleDraft::new("Guest", Permissions::from_bits(0)).unwrap()
            )
            .unwrap()
            .name,
        "Guest"
    );
    assert_eq!(client.delete_guild_role(guild, id), Ok(()));
    assert!(Permissions::try_from("-1".to_owned()).is_err());
    server.join().unwrap();
}

#[test]
fn member_management_uses_guild_scoped_routes_and_checks_user_identity() {
    use crate::RoleId;

    const MEMBER: &str = r#"{"user":{"id":"17","username":"fixture"},"nick":null,"roles":["18"]}"#;
    let (client, server) = fixture(vec![
        Reply {
            request_line: "GET /api/v10/guilds/10/members?limit=20&after=16 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"[{"user":{"id":"17","username":"fixture"},"nick":"Fixture","roles":[]}]"#,
        },
        Reply {
            request_line: "PUT /api/v10/guilds/10/members/17/roles/18 HTTP/1.1",
            request_json: None,
            status: "204 No Content",
            headers: "",
            body: "",
        },
        Reply {
            request_line: "PATCH /api/v10/guilds/10/members/17 HTTP/1.1",
            request_json: Some(json!({"nick":null})),
            status: "200 OK",
            headers: "",
            body: MEMBER,
        },
        Reply {
            request_line: "GET /api/v10/guilds/10/members/16 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: MEMBER,
        },
        Reply {
            request_line: "DELETE /api/v10/guilds/10/members/17/roles/18 HTTP/1.1",
            request_json: None,
            status: "204 No Content",
            headers: "",
            body: "",
        },
    ]);
    let guild = GuildId::new(10).unwrap();
    let user = UserId::new(17).unwrap();
    let after = UserId::new(16).unwrap();
    let role = RoleId::new(18).unwrap();
    let page = MemberPage::new(20).unwrap().after(after);
    assert_eq!(client.guild_members(guild, page).unwrap()[0].user.id, user);
    assert_eq!(client.grant_member_role(guild, user, role), Ok(()));
    assert_eq!(
        client.set_member_nickname(guild, user, None).unwrap().roles,
        vec![role]
    );
    assert_eq!(
        client.guild_member(guild, after),
        Err(RestError::IdentityMismatch)
    );
    assert_eq!(client.revoke_member_role(guild, user, role), Ok(()));
    assert_eq!(MemberPage::new(1001), Err(RestError::InvalidGuildChange));
    server.join().unwrap();
}

struct Reply {
    request_line: &'static str,
    request_json: Option<Value>,
    status: &'static str,
    headers: &'static str,
    body: &'static str,
}

fn fixture(replies: Vec<Reply>) -> (RestClient, JoinHandle<()>) {
    fixture_with_response_length(replies, None)
}

fn fixture_with_response_length(
    replies: Vec<Reply>,
    first_body_length: Option<usize>,
) -> (RestClient, JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let base = format!("http://{}/api/v10", listener.local_addr().unwrap());
    let client = RestClient::with_base(
        &Application::new(ApplicationId::new(42).unwrap()),
        BotToken::new(TOKEN.into()).unwrap(),
        base,
    )
    .unwrap();
    let server = thread::spawn(move || {
        for (index, reply) in replies.into_iter().enumerate() {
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
            let mut content_length = None;
            let mut uses_transfer_encoding = false;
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
                    content_length = Some(value.trim().parse().unwrap());
                }
                if name.eq_ignore_ascii_case("transfer-encoding") {
                    uses_transfer_encoding = true;
                }
            }
            assert_eq!(auth.as_deref(), Some("Bot bot-fixture.only"));
            if let Some(expected) = reply.request_json {
                let mut body = vec![0; content_length.unwrap()];
                reader.read_exact(&mut body).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
            } else {
                assert_eq!(content_length.unwrap_or(0), 0);
                if reply.request_line.starts_with("PUT ") {
                    assert_eq!(content_length, Some(0));
                    assert!(!uses_transfer_encoding);
                }
            }
            let body_length = if index == 0 {
                first_body_length.unwrap_or(reply.body.len())
            } else {
                reply.body.len()
            };
            write!(
                stream,
                "HTTP/1.1 {}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n{}\r\n{}",
                reply.status, body_length, reply.headers, reply.body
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
            request_line: "GET /api/v10/applications/42/commands/80 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"{"id":"80","application_id":"42","name":"find","type":1,"description":"Find"}"#,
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
fn a_command_update_cannot_rename_a_command_of_another_type() {
    use crate::commands::ContextCommandKind;

    let (client, server) = fixture(vec![Reply {
        request_line: "GET /api/v10/applications/42/commands/80 HTTP/1.1",
        request_json: None,
        status: "200 OK",
        headers: "",
        body: r#"{"id":"80","application_id":"42","name":"Inspect User","type":2,"description":""}"#,
    }]);
    let definition = ContextMenuCommand::new(ContextCommandKind::Message, "Read Message").unwrap();
    assert_eq!(
        client.update_context_command(
            CommandScope::Global,
            CommandId::new(80).unwrap(),
            &definition
        ),
        Err(RestError::IdentityMismatch),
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
fn channel_messages_paginate_and_support_safe_text_writes() {
    let (client, server) = fixture(vec![
        Reply {
            request_line: "GET /api/v10/channels/10/messages?limit=2&before=12 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"[{"id":"11","channel_id":"10","author":{"id":"20","username":"fixture"},"content":"later"},
                {"id":"10","channel_id":"10","author":{"id":"20","username":"fixture"},"content":"earlier"}]"#,
        },
        Reply {
            request_line: "POST /api/v10/channels/10/messages HTTP/1.1",
            request_json: Some(
                json!({"content":"@everyone fixture","allowed_mentions":{"parse":[]},"nonce":"fixture-1","enforce_nonce":true}),
            ),
            status: "200 OK",
            headers: "",
            body: r#"{"id":"12","channel_id":"10","author":{"id":"20","username":"fixture"},"content":"@everyone fixture"}"#,
        },
        Reply {
            request_line: "PATCH /api/v10/channels/10/messages/12 HTTP/1.1",
            request_json: Some(json!({"content":"edited","allowed_mentions":{"parse":[]}})),
            status: "200 OK",
            headers: "",
            body: r#"{"id":"12","channel_id":"10","author":{"id":"20","username":"fixture"},"content":"edited"}"#,
        },
        Reply {
            request_line: "DELETE /api/v10/channels/10/messages/12 HTTP/1.1",
            request_json: None,
            status: "204 No Content",
            headers: "",
            body: "",
        },
    ]);
    let channel = ChannelId::new(10).unwrap();
    let id = MessageId::new(12).unwrap();
    let page = MessagePage::new(2)
        .unwrap()
        .with_cursor(MessageCursor::Before(id));
    let messages = client.messages(channel, page).unwrap();
    assert_eq!(
        messages
            .iter()
            .map(|message| message.id.get())
            .collect::<Vec<_>>(),
        [11, 10]
    );
    let draft = MessageDraft::new("@everyone fixture")
        .unwrap()
        .with_nonce("fixture-1")
        .unwrap();
    assert_eq!(client.send_message(channel, &draft).unwrap().id, id);
    assert_eq!(
        client.edit_message(channel, id, "edited").unwrap().content,
        "edited"
    );
    assert_eq!(client.delete_message(channel, id), Ok(()));
    server.join().unwrap();
}

#[test]
fn message_requests_reject_invalid_input_and_response_identity() {
    let (client, server) = fixture(vec![
        Reply {
            request_line: "GET /api/v10/channels/10/messages?limit=50 HTTP/1.1",
            request_json: None,
            status: "200 OK",
            headers: "",
            body: r#"[{"id":"12","channel_id":"11","author":{"id":"20","username":"fixture"},"content":"wrong channel"}]"#,
        },
        Reply {
            request_line: "PATCH /api/v10/channels/10/messages/12 HTTP/1.1",
            request_json: Some(json!({"content":"edited","allowed_mentions":{"parse":[]}})),
            status: "200 OK",
            headers: "",
            body: r#"{"id":"13","channel_id":"10","author":{"id":"20","username":"fixture"},"content":"Wrong ID"}"#,
        },
    ]);
    let channel = ChannelId::new(10).unwrap();
    let id = MessageId::new(12).unwrap();
    assert_eq!(MessagePage::new(0), Err(RestError::InvalidMessage));
    assert_eq!(MessagePage::new(101), Err(RestError::InvalidMessage));
    assert_eq!(
        MessageDraft::new("text")
            .unwrap()
            .with_nonce("a".repeat(26)),
        Err(RestError::InvalidMessage)
    );
    assert_eq!(
        client.edit_message(channel, id, ""),
        Err(RestError::InvalidMessage)
    );
    assert_eq!(
        client.messages(channel, MessagePage::default()),
        Err(RestError::IdentityMismatch)
    );
    assert_eq!(
        client.edit_message(channel, id, "edited"),
        Err(RestError::IdentityMismatch)
    );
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
fn a_disconnected_post_reports_an_uncertain_outcome_and_is_not_replayed() {
    let (client, server) = fixture_with_response_length(
        vec![
            Reply {
                request_line: "POST /api/v10/channels/10/messages HTTP/1.1",
                request_json: Some(json!({"content":"fixture","allowed_mentions":{"parse":[]}})),
                status: "200 OK",
                headers: "",
                body: "",
            },
            Reply {
                request_line: "GET /api/v10/channels/10/messages?limit=50 HTTP/1.1",
                request_json: None,
                status: "200 OK",
                headers: "",
                body: "[]",
            },
        ],
        Some(256),
    );
    let channel = ChannelId::new(10).unwrap();
    let message = MessageDraft::new("fixture").unwrap();
    assert_eq!(
        client.send_message(channel, &message),
        Err(RestError::Transport)
    );
    assert!(
        client
            .messages(channel, MessagePage::default())
            .unwrap()
            .is_empty()
    );
    server.join().unwrap();
}

#[cfg(feature = "gateway")]
#[test]
fn gateway_discovery_distinguishes_idle_and_exhausted_quota_on_the_rest_path() {
    use crate::gateway::{Gateway, GatewayError, Intents};

    let application = || Reply {
        request_line: "GET /api/v10/applications/@me HTTP/1.1",
        request_json: None,
        status: "200 OK",
        headers: "",
        body: r#"{"id":"42","name":"fixture"}"#,
    };
    let quota = |body| Reply {
        request_line: "GET /api/v10/gateway/bot HTTP/1.1",
        request_json: None,
        status: "200 OK",
        headers: "",
        body,
    };
    let (client, server) = fixture(vec![
        application(),
        quota(
            r#"{"url":"wss://gateway.discord.gg","shards":1,"session_start_limit":{"total":1,"remaining":1,"reset_after":0,"max_concurrency":1}}"#,
        ),
        application(),
        quota(
            r#"{"url":"wss://gateway.discord.gg","shards":1,"session_start_limit":{"total":1,"remaining":0,"reset_after":0,"max_concurrency":1}}"#,
        ),
        application(),
        quota(
            r#"{"url":"wss://gateway.discord.gg","shards":1,"session_start_limit":{"total":1,"remaining":0,"reset_after":10000,"max_concurrency":1}}"#,
        ),
    ]);
    assert!(Gateway::discover(&client, Intents::NONE).is_ok());
    assert_eq!(
        Gateway::discover(&client, Intents::NONE).err(),
        Some(GatewayError::InvalidDiscovery)
    );
    assert_eq!(
        Gateway::discover(&client, Intents::NONE).err(),
        Some(GatewayError::SessionStartLimited {
            retry_after: Duration::from_secs(10),
        })
    );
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
