# Architecture

## Application core

- Application identity is the root abstraction. HTTP interactions, REST and
  Gateway are optional Cargo features in one Rust 2024 library with MSRV 1.85.
  Only Serde is enabled by default.
- Discord API v10 is the target. Identifiers are typed nonzero u64 resource
  IDs. JSON serialization emits decimal strings and deserialization accepts
  decimal strings or exact unsigned JSON integers. Zero pagination cursors are
  a separate future concept. Self-describing formats are required for this
  deserializer. Leading decimal zeros normalize on serialization.
- Application identity checks are not authentication. HTTP signature
  verification must precede dispatch, and identity must match the configured app.
- Bot tokens are opt-in, have redacted Debug, and are not serializable or
  implicitly printable. Syntax checks do not verify ownership. Explicit secret
  exposure and ordinary String storage are documented limitations; zeroization
  is not promised.
- Core public keys are parsed as 32 raw bytes. Constructing an HTTP verifier
  validates the Ed25519 key before accepting requests.
- Core and transport errors use typed categories and omit raw credentials.
- No network operations, async runtime, framework or background workers in core.
- Environment-loading integration tests use isolated child test processes to avoid
  modifying process-global variables or exposing inherited credentials.
- Cargo.lock is committed and CI must not resolve replacement versions. The
  CI-only cargo-deny tool checks advisories, dependency licenses and sources.
  MIT, Apache-2.0 and Unicode-3.0 form the initial proposed allowlist; Talos
  remains unpublished without an assigned project license.

## Transport slices

- HTTP interactions use the MIT-licensed `ed25519-compact` verifier over the
  timestamp and raw body, then bind the parsed interaction to the configured
  application. The verifier uses a five-minute clock window and a 1 MiB body
  cap. HTTP adapters own header extraction, read limits, the response deadline
  and delivery deduplication. The dispatcher uses Discord command IDs after
  verification. Initial callbacks support PONG, text replies with mentions
  disabled, and typed suggestions for a verified autocomplete focus. Message
  action rows support interactive buttons and string or entity selects.
  Commands and components can open text-input modals using Label components.
  Signed submissions also accept text inputs in older Action Rows. Component
  and modal handlers receive verified actor and source IDs with their input.
- Deferred callbacks carry only the supported visibility flag. The optional
  interaction-webhook client consumes credentials from authenticated deliveries
  and binds them to the configured application. The lifetime is bounded by the
  signed timestamp and interaction creation time. Webhook routes use libcurl
  with per-handle wire tracing disabled because Discord puts the credential in
  the request path. The existing rate-limit coordinator keys these requests
  by interaction ID. Once the adapter delivers a deferred acknowledgement, the
  response session requires an explicit original-message edit before creating
  a follow-up.
- REST uses `ureq` synchronously with the platform TLS trust store, fixed
  Discord v10 origin, disabled redirects, a 10-second deadline and an 8 MiB
  response cap. Resource reads check the returned IDs. Command requests support
  global and guild scopes, validate response identity and scope, and model
  option trees and choices. POST can replace a command of the same name.
  Channel messages support cursor-based reads and text writes. The client
  disables mentions on writes and can opt in to Discord's send deduplication
  with a nonce.
  The client coordinates observed Discord bucket and global cooldowns
  with one request in flight. Overlapping calls receive `Busy` and callers
  decide when to retry. Coordination is local to the client. Missing or invalid
  reset timing on an exhausted bucket triggers a 60-second cooldown.
- Installation links use explicit Discord installation types and request only
  the scopes needed for the selected install. Global command contexts are
  validated before requests. The optional OAuth2 client generates S256 PKCE
  material and one-time state, validates issuer and application identity, and
  uses a bounded form-encoded token exchange over the REST TLS configuration.
  Pending state expires after ten minutes and belongs to the caller's
  server-side session. Token and client-secret Debug output omits secrets.
- Gateway uses the existing REST identity and session discovery, native TLS,
  and Soketto WebSocket framing. It connects directly or over a configured
  HTTP CONNECT proxy, then validates the Discord host over TLS. Proxy bypass
  follows `NO_PROXY`. The caller drives the future on its executor. The session
  binds READY to the configured application, validates the resume host, and
  tracks the most recent delivered sequence. Connection setup, handshake,
  writes and heartbeat acknowledgements have deadlines. Shards sharing a
  REST client coordinate the Identify budget and concurrency buckets. READY
  is checked against the configured shard. Resume retries are bounded and
  fresh Identify requires discovery. Message creation dispatches can use the
  REST message type. Optional zlib-stream compression keeps one inflater per
  socket and bounds both the compressed and decompressed packet. Additional
  dispatch types and zstd transport compression remain open.

## Protocol references

- [Discord API reference](https://docs.discord.com/developers/reference)
- [Receiving and responding to interactions](https://docs.discord.com/developers/interactions/receiving-and-responding)
- [Discord application commands](https://docs.discord.com/developers/interactions/application-commands)
- [Discord components](https://docs.discord.com/developers/components/reference)
- [Discord OAuth2](https://docs.discord.com/developers/topics/oauth2)
- [Discord rate limits](https://docs.discord.com/developers/topics/rate-limits)
- [Discord Gateway](https://docs.discord.com/developers/events/gateway)
- [Serde custom serialization](https://serde.rs/custom-serialization.html)

## Roadmap

01. Application core
02. Signed HTTP interactions, PING/PONG and first command
03. REST transport and rate-limit coordination
04. Application command registration and dispatch
05. Interaction response lifecycle
06. Components and modals
07. Installation contexts and OAuth2
08. Discord resource APIs
09. Optional Gateway
10. Production readiness, packaging and release
