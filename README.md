# Talos

Talos is an application-first Discord API v10 library written in Rust. The
default build provides application identity, typed Discord IDs and explicitly
loaded credentials.

## Progress stamp · December 5, 2026

| Area | Current status |
| --- | --- |
| Interactions | Signed slash and context-menu commands, autocomplete, buttons, selects, and text-input modals. Deferred replies, original-response edits, and follow-ups are implemented. |
| REST and OAuth2 | Global and guild command management, channel message pagination, text writes and attachment uploads, guild member and role management, installation links, OAuth2 with PKCE, profile reads, and token refresh. |
| Gateway | Shard selection, shared Identify quotas, heartbeat, bounded Resume retries, HTTP CONNECT proxy support, zlib-stream and optional zstd-stream compression, and typed message, channel, member, and role events. |
| Voice | Guild voice join, move, and leave, Voice Gateway v8 Resume, UDP discovery, and sending and receiving DAVE-encrypted Opus. |
| Verification | Voice negotiation and encrypted media are covered by local fixtures. The existing core suite also passed on Windows and macOS, and the main Gateway connector decoded live HELLO messages with both compression modes. |
| Remaining | Authenticated Discord voice, Gateway, interaction, and OAuth2 verification. |

The project is **85% complete** against the
[completion checklist](docs/progress.md#completion-checklist). See the
[test-guild example](docs/discord-smoke.md) and
[verification record](docs/progress.md#transport-verification).

## Discord transports

| Cargo feature | Current API |
| --- | --- |
| `interactions` | Verify and dispatch signed slash commands, autocomplete, buttons, selects, and text-input modals |
| `interaction-webhooks` | Edit and delete an original interaction response, and create, read, edit, or delete follow-ups |
| `rest` | Bot-authenticated resource reads, channel message operations, command management, and Gateway discovery |
| `oauth2` | Discord OAuth2 code grants with S256 PKCE, token refresh, and authorized profile reads. Enables `rest`. |
| `gateway` | Sharded JSON WebSocket sessions with Identify coordination, dispatch, heartbeat, bounded Resume retries, HTTP CONNECT proxy support, and zlib-stream compression. Enables `rest`. |
| `gateway-zstd` | Adds `GatewayCompression::ZstdStream` to the Gateway connector. Enables `gateway`. |
| `voice` | Guild voice state control, Voice Gateway v8, UDP transport, and bidirectional DAVE-encrypted Opus. Enables `gateway`. |

See the [architecture](docs/architecture.md) and [progress ledger](docs/progress.md).

## Usage

```rust
use talos::{Application, ApplicationId};

fn main() -> talos::Result<()> {
    let id: ApplicationId = "123456789012345678".parse()?;
    let app = Application::new(id);
    app.ensure_identity(id)?;
    Ok(())
}
```

Alternatively, `Application::from_env()` reads the required
`DISCORD_APPLICATION_ID` and optional `DISCORD_PUBLIC_KEY` (64 hex characters).
`BotToken::from_env()` reads `DISCORD_BOT_TOKEN` separately when outbound
authentication is needed. Never commit or log credentials. Loading configuration
does not prove that credentials are valid at Discord.

### Signed HTTP interactions

Enable `interactions` and create one verifier at HTTP server startup. Pass
the original request body and a single value for each Discord signature header
from your HTTP adapter.

```rust
use talos::interactions::{
    CommandMessage, Interaction, InteractionError, InteractionResponse, InteractionVerifier,
};

fn respond(
    verifier: &InteractionVerifier,
    signature: &str,
    timestamp: &str,
    body: &[u8],
) -> Result<InteractionResponse, InteractionError> {
    match verifier.verify(signature, timestamp, body)? {
        Interaction::Ping => Ok(InteractionResponse::Pong),
        Interaction::Command(command) if command.name == "ping" => {
            Ok(InteractionResponse::Message(CommandMessage::new("Pong!")?))
        }
        _ => Err(InteractionError::UnsupportedInteraction),
    }
}
```

Return callbacks as JSON with HTTP 200 within three seconds. Cap the body
while reading it and use `InteractionError::http_status()` for verification
failures. Verify deliveries before using their IDs for deduplication, and
deduplicate before applying side effects.

Use `CommandDispatcher` to verify and route requests in one call. Register
handlers at startup with the IDs returned by Discord. Register autocomplete
handlers separately for commands that declare autocomplete options.
Use `ContextMenuCommand` to register a user or message context-menu command.
`register_context_menu` handlers receive the verified actor and typed target.

Attach validated `ActionRow` values to a reply with
`CommandMessage::with_components`. Register buttons and selects with
`CommandDispatcher::register_component` and text-input submissions with
`register_modal`. The dispatcher routes these requests by their application-defined
`CustomId`. Handlers can use the verified actor and source IDs to authorize
changes to application data. A slash command or component handler can open a
`Modal`, and component handlers can update their source message.

### Deferred replies and follow-ups

Return `CommandResponse::Deferred(DeferredVisibility::Public)` or use
`DeferredVisibility::Ephemeral` to acknowledge work that will outlast
Discord's three-second response deadline. Enable `interaction-webhooks` for
`CommandDispatcher::dispatch_with_token`, which returns the callback and an
opaque credential extracted from the verified request.

After delivering the initial callback, start an `InteractionWebhooks` response
session with `after_callback`. Finish a deferred original using
`edit_original`, then call `create_followup` for additional messages. The
session also provides the read, edit, and delete endpoints for originals and
follow-ups. The credential expires within 15 minutes of the verified event.
This client uses the interaction credential and works without bot credentials.

### REST and Gateway

Enable `rest` to register the command with a bot token. Calls are synchronous.

```rust
use talos::{Application, BotToken, rest::{ChatInputCommand, RestClient}};

fn register_ping() -> Result<(), Box<dyn std::error::Error>> {
    let rest = RestClient::new(&Application::from_env()?, BotToken::from_env()?)?;
    rest.current_application()?;
    rest.create_global_command(&ChatInputCommand::new("ping", "Replies with Pong")?)?;
    Ok(())
}
```

Use `CommandScope::Guild(guild_id)` with `RestClient::create_command` to
register a guild command. The same scope selects which commands to list,
read, update, or delete. `ChatInputCommand::with_options` supports parameters,
subcommands, choices, and autocomplete. Updates verify the command type
before sending a PATCH. An empty options list clears the previous options.

Use `MessagePage` to list channel messages with a before, after, or around
cursor. Text sends and edits disable mention parsing. A `MessageDraft` can
carry a stable nonce so Discord can deduplicate an intended send within its
nonce window.
Use `AttachmentUpload` and `send_message_with_attachments` to upload file
bytes, with or without accompanying text.

Share a single `RestClient` for a bot token so its callers share observed
rate limits. A rate-limited call returns its cooldown. A timeout or transport
failure can leave a write's outcome uncertain. Read the relevant Discord
resource before deciding whether to send another write.

With `gateway` enabled, call `Gateway::discover(&rest, intents)` during
blocking setup, then drive `Gateway::run` from your async executor. The
handler receives Discord dispatches and returns `ControlFlow::Continue(())`
or `ControlFlow::Break(())` to end the session. Keep the handler brief so the
future can service heartbeats. Inspect the returned outcome and use caller-owned
backoff before invoking `run` again on a resumable session.
For multiple shards, call `Gateway::discover_shard` with one `Shard` per
index and the same `RestClient` for every shard. The client coordinates
Discord's Identify quota and concurrency buckets. If simultaneous REST calls
return `Busy`, retry discovery with caller-owned backoff. `run_with_resume` retries
recoverable disconnects with bounded backoff. Rediscover the same shard when
Discord requires a fresh Identify. Use `Gateway::discover_with_compression`
with `GatewayCompression::ZlibStream` to opt into compressed inbound packets.
With `gateway-zstd` enabled, you can select
`GatewayCompression::ZstdStream` instead.
The Gateway honors the environment's HTTP CONNECT proxy and `NO_PROXY`
settings. TLS validates the Discord host whether the connection is direct or
tunneled. Use `Dispatch::typed` for message, channel, member, and role events.
All dispatches expose their raw JSON in `Dispatch::data`.

### Guild voice

Enable `voice` and `Intents::GUILD_VOICE_STATES`. Use `Gateway::voice_control`
to join a channel and `VoiceJoin` to collect the matching voice state and
server dispatches. Run `VoiceSession` alongside the main Gateway to send and
receive Opus and recover resumable Voice Gateway disconnects. The voice
feature builds with Rust 1.91 or newer and Cargo. See the
[voice guide and test-guild example](docs/voice.md).

### Installation and OAuth2

`installation::Installation` builds Discord links for guild commands, guild
bot installs with explicit permissions, and user-installed commands. Enable
the corresponding install contexts in Discord's Developer Portal. Use
`ChatInputCommand::for_contexts` to set a global command's installation types
and interaction surfaces.

Enable `oauth2` for user authorization. `OAuthClient::authorize` creates a
browser URL and a pending authorization to store in the initiating user's
server-side session. On callback, remove that pending authorization from the
session and pass the single `code`, `state`, and `iss` parameters to
`OAuthClient::exchange`. Refresh responses contain replacement tokens.
Replace the previous token pair atomically in protected storage and
serialize refreshes for each grant.
An `identify` grant can read the current account with `OAuthClient::current_user`.

## Development

The core and signed interactions build with Rust 1.85. REST and the main
Gateway require Rust 1.90. Voice and `--all-features` checks require Rust
1.91 or newer. The independent `gateway-zstd` and `interaction-webhooks`
features use native dependencies. Install Cargo, rustfmt, and Clippy through
the normal Rust toolchain.

```sh
cargo fetch --locked
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
cargo test --no-default-features --locked
cargo test --examples --all-features --locked
cargo build --release --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
cargo package --all-features --locked
```

The committed Cargo.lock is required by CI. Do not regenerate it during normal
builds. To run dependency advisory, license and source checks, install the
pinned CI tool on stable Rust and run:

```sh
cargo install cargo-deny --version 0.22.3 --locked
cargo deny --all-features --locked check advisories licenses sources
```

GitHub Actions runs the core checks and individual feature builds on Linux,
Windows, and macOS. See the [release checklist](docs/release-checklist.md) for
the candidate gates and the [Discord smoke guide](docs/discord-smoke.md) for
operator steps.

The [local benchmarks](docs/performance.md) measure snowflake decoding,
signed interaction verification, Gateway decoding, and REST rate limits.

## License

Talos is available under either the [MIT License](LICENSE-MIT) or the
[Apache License, Version 2.0](LICENSE-APACHE), at your option.
