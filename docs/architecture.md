# Architecture

## Application core

- Application identity is the root abstraction. HTTP interactions, REST and
  Gateway are optional Cargo features in one Rust 2024 library. The core
  requires Rust 1.85. Only Serde is enabled by default.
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
  Talos is dual-licensed under MIT and Apache-2.0 and remains unpublished.
  The dependency license policy allows MIT, Apache-2.0 and Unicode-3.0, with
  version-specific exceptions for the optional Zstd decoder and Rust
  cryptography dependencies.

## Transport slices

- HTTP interactions use the MIT-licensed `ed25519-compact` verifier over the
  timestamp and raw body, then bind the parsed interaction to the configured
  application. The verifier uses a five-minute clock window and a 1 MiB body
  cap. HTTP adapters own header extraction, read limits, the response deadline
  and delivery deduplication before side-effecting handlers. The dispatcher
  routes verified command IDs after checking the supplied option tree and value
  types. Callers validate their command-specific schema and authorization.
  Initial callbacks support PONG, text replies with mentions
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
  a follow-up. The client does not cache message data or supply local fallbacks
  when Discord declines a read, edit, or delete.
- REST uses `ureq` synchronously with the platform TLS trust store, fixed
  Discord v10 origin, disabled redirects, a 10-second deadline and an 8 MiB
  response cap. Resource reads check the returned IDs. Command requests support
  global and guild scopes, validate response identity and scope, and model
  option trees and choices. Updates read the target before PATCH to verify its
  type. POST can replace a command of the same name and type.
  Channel messages support cursor-based reads and text writes. The client
  disables mentions on writes and can opt in to Discord's send deduplication
  with a nonce.
  The client coordinates observed Discord bucket and global cooldowns
  with one request in flight. Overlapping calls receive `Busy` and callers
  decide when to retry. Coordination is local to the client. HTTP 429 uses
  Discord's retry timing when available. Without usable timing an exhausted
  bucket gets a 60-second cooldown. Callers reconcile ambiguous writes with
  authoritative state before considering another write.
- Installation links use explicit Discord installation types and request only
  the scopes needed for the selected install. Global command contexts are
  validated before requests. The optional OAuth2 client generates S256 PKCE
  material and one-time state, validates issuer and application identity, and
  uses a bounded form-encoded token exchange over the REST TLS configuration.
  Pending state expires after ten minutes and belongs to the caller's
  server-side session. Callers serialize refreshes per grant and atomically
  store replacement tokens. Token and client-secret Debug output omits secrets.
- Gateway uses the existing REST identity and session discovery, Rustls,
  and Soketto WebSocket framing. It connects directly or over a configured
  HTTP CONNECT proxy, then validates the Discord host over TLS. Proxy bypass
  follows `NO_PROXY`. The caller drives the future on its executor. The session
  binds READY to the configured application, validates the resume host, and
  tracks the most recent delivered sequence. Connection setup, handshake,
  writes and heartbeat acknowledgements have deadlines. Shards sharing a
  REST client coordinate the Identify budget and concurrency buckets. READY
  is checked against the configured shard. A full quota can arrive before its
  countdown starts. That observation can expire locally, and rediscovery can
  refresh it while preserving reserved slots. Replenishment requires discovery
  that starts after Discord's observed reset period. Resume retries are bounded
  and fresh Identify requires discovery. Typed dispatches reuse REST types for
  message, channel, member, and role data. Optional zlib-stream and
  zstd-stream compression keep one decoding context per socket and bound
  both inbound and decompressed message sizes.
- Voice uses the main Gateway to update guild voice state and correlate the
  bot's state and server dispatches. A separate Voice Gateway v8 connection
  validates the Discord media hostname and negotiates the UDP transport.
  Ordered WebSocket messages drive heartbeat acknowledgements, buffered Resume,
  and DAVE group transitions. OpenMLS with the Rind provider manages the group,
  and Talos encrypts Opus frames with keys derived from the OpenMLS exporter.
  UDP packets also use Discord's negotiated transport cipher.
  The voice future applies bounded backoff and preserves media state across
  recoverable WebSocket disconnects. Callers own audio encoding, decoding, and
  buffering. The optional voice feature builds with Rust 1.91 and Cargo.
  See the [voice guide](voice.md).

## Protocol references

- [Discord API reference](https://docs.discord.com/developers/reference)
- [Receiving and responding to interactions](https://docs.discord.com/developers/interactions/receiving-and-responding)
- [Discord application commands](https://docs.discord.com/developers/interactions/application-commands)
- [Discord components](https://docs.discord.com/developers/components/reference)
- [Discord OAuth2](https://docs.discord.com/developers/topics/oauth2)
- [Discord rate limits](https://docs.discord.com/developers/topics/rate-limits)
- [Discord Gateway](https://docs.discord.com/developers/events/gateway)
- [Discord Voice Connections](https://docs.discord.com/developers/topics/voice-connections)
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
