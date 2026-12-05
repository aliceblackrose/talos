# Progress ledger

As of December 4, 2026, Talos is **85% complete** against the checklist
below. 17 of 20 completion items are checked. Each item counts equally,
including live verification, platform checks, and release preparation.

## Completion checklist

Checked items have supporting implementation or verification evidence below.

### Implemented

- [x] Typed Discord IDs, application identity, and credential loading
- [x] Signed HTTP interactions for PING, slash commands, and autocomplete
- [x] Global and guild slash-command management and dispatch
- [x] User and message context-menu command management and signed dispatch
- [x] Buttons, select menus, and text-input modals
- [x] Deferred replies and original-message and follow-up operations
- [x] REST rate-limit handling, channel message pagination, and text writes
- [x] Guild member reads and nicknames, role assignments, and role management
- [x] Bounded channel-message attachment uploads and attachment metadata
- [x] Installation contexts, OAuth2 with PKCE, token refresh, and profile reads
- [x] Gateway shard selection, Identify quotas, heartbeat, bounded Resume, proxy support, and zlib-stream compression
- [x] Optional Gateway zstd-stream compression with bounded buffering and Rust 1.85 support
- [x] Typed Gateway message creation and deletion, channel, guild member, and guild role dispatches
- [x] Runnable examples for signed delivery and follow-ups, Gateway Identify and Resume, and OAuth2 refresh
- [x] Linux tests, lint, release builds, rustdoc, and dependency checks

### Verification and release

- [ ] Configure test app credentials securely in Cloud
- [ ] Run authenticated checks in the designated Discord test guild for command registration, signed delivery, follow-ups, and Gateway Identify and Resume
- [ ] Verify a live OAuth2 authorization and token refresh with the test app
- [x] Run and verify Windows and macOS checks
- [x] Confirm the project license and verify local crate packaging

The [cross-platform GitHub Actions run](https://github.com/aliceblackrose/talos/actions/runs/47450166112)
passed on Linux (Rust 1.85 and stable), Windows (stable), and macOS (stable)
at `eacc4fc`. This run verified the empty-body role grant fix on macOS.
`cargo +1.85.0 package --all-features --locked --allow-dirty` packaged and
verified the crate locally with the MIT and Apache-2.0 license files.

## Phase 01 — Application core

Status: tested on Linux at the branch baseline `696f8e6`, including the
locked dependencies and isolated environment regression cases.

| Acceptance criterion | Evidence | Status |
| --- | --- | --- |
| Cargo configuration | Cargo.toml | Verified on Linux |
| Typed resource IDs | src/id.rs | Verified by initial CI |
| Application identity | src/application.rs | Verified by initial CI |
| Credential parsing and redaction | src/credentials.rs | Verified by initial CI |
| Categorized errors | src/error.rs | Verified by initial CI |
| Wire serialization and malformed input tests | tests/application_core.rs | Six tests passed in initial CI |
| Type separation | compile-fail doc test | Passed in initial CI |
| Environment loading | tests/environment.rs | Eleven isolated cases passed locally |
| Documentation | README.md, docs/architecture.md | Initial CI and local rustdoc passed |
| Reproducible dependency resolution | Cargo.lock | Locked fetch and build passed at the branch baseline |
| Advisory, license and source checks | deny.toml, CI | Passed locally with all transport features |

## Validation evidence

- Inspected main: only AGENTS.md; no prior implementation, manifests, CI or tests.
- Local `command -v cargo` and `command -v rustc`: neither executable found.
- GitHub Actions run 47424672115: dependency resolution succeeded; formatting
  failed on both toolchains; subsequent gates were skipped.
- GitHub Actions run 47424866823 at bd24c4f: success on Rust 1.85.0 and stable
  on Linux. Rust 1.85 logs confirm all the following commands passed:
  - `cargo generate-lockfile` (11 registry packages)
  - `cargo fmt --all -- --check`
  - `cargo clippy --all-targets --all-features --locked -- -D warnings`
  - `cargo test --all-features --locked` (six integration tests, one doc test)
  - `cargo build --release --locked`
  - `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked`
- Cargo.lock copied from the generated lockfile printed in job 145362607631.
  No versions or checksums invented. CI now uses `cargo fetch --locked`.
- GitHub Actions run 47425412733 at 3434d0e: locked dependency fetch passed
  on both toolchains; rustfmt reported one subprocess-test layout difference.
  Later core gates were skipped. Applied the reported formatting correction;
  the dependency audit had not completed at the time of this update.
- On Linux with Rust 1.85.0 at `696f8e6`, locked fetch, formatting, Clippy,
  tests (including all eleven isolated environment cases), release build and
  rustdoc passed. This was a local run.
- Live Discord integration: out of scope for Phase 01. No live credentials used.

## Exit gates

Pass locked CI and dependency checks, inspect the final diff and record
results. See the completion checklist for platform and packaging evidence.
The crate remains unpublished.

## Phase 02 — Signed HTTP interactions

The `interactions` feature verifies Ed25519 signatures before parsing,
checks timestamps and application identity, and builds PONG and slash-command
text callbacks. Five tests cover signed requests, malformed and tampered
payloads, timestamp and body limits, invalid keys, and response serialization.
Hosting and verifying an endpoint in Discord's Developer Portal remain open.

## Phases 03 and 08 — Initial REST and resource reads

The `rest` feature implements application, user, channel, guild and message
reads, global command listing and registration, and bot Gateway discovery.
Seven tests cover HTTP routes and JSON, response identity and size limits,
redirects, overlapping requests, and route and global cooldowns. Additional
resource endpoints and response lifecycle operations remain open.

### Channel message operations

Channel message pages support before, after, and around cursors. Text sends,
edits, and deletes use the existing rate-limit coordinator. Sends can opt into
Discord's nonce deduplication, and sends and edits disable mention parsing.
Loopback tests verified pagination order, write payloads, identity checks, and
delete status handling. Live write checks remain open.

At the `7039b97` baseline plus these changes,
`cargo test --all-features --locked` (39 tests) and
`cargo clippy --all-targets --all-features --locked -- -D warnings`
passed locally on Linux with Rust 1.85.0 and stable 1.100.1. Rust 1.85.0
also passed `cargo fmt --all -- --check`, `cargo check --features rest
--locked`, the all-features release build, and warning-free rustdoc.

### Guild members and roles

Guild member pagination, nickname changes, role assignment and revocation, and
role listing, creation, editing, and deletion are implemented. Permissions
retain their decimal representation, including values larger than a 64-bit
integer. Loopback tests cover the guild-scoped routes, user identity checks,
and permission precision. Live guild operations require the test app.

`cargo test --all-features --locked` (54 tests) and all-feature Clippy were
green on Rust 1.85 and stable. The REST-only feature check, all-feature
release build, formatting, and rustdoc passed on Rust 1.85.

### Channel message attachment uploads

The REST client sends bounded multipart uploads with Discord's
`payload_json` and indexed file parts. Callers provide bytes directly;
the filename is validated before serialization. Returned attachment metadata
omits signed download URLs in debug output. Loopback tests verify the exact
HTTP request, binary payload, response decoding, unsafe filename rejection,
and the upload cap. Live file uploads remain unverified.

`cargo test --all-features --locked` (56 tests) and all-feature Clippy passed
on Rust 1.85 and stable. The REST-only feature check, all-feature release
build, formatting, and rustdoc passed on Rust 1.85.

## Phase 04 — Application command management and dispatch

REST can list, get, create, update and delete global and guild commands.
Slash command definitions support typed options, nested subcommands, static
choices and autocomplete. The dispatcher verifies signed requests before
routing slash commands and autocomplete by command ID. Loopback HTTP verifies
request methods, paths, update and delete bodies, and response scope and IDs.
Signed fixtures cover dispatch, rejected requests, invalid autocomplete focus
and suggestion limits. Live application checks remain open.

At the `866758e` baseline plus these changes, `cargo fmt --all -- --check`,
`cargo clippy --all-targets --all-features --locked -- -D warnings`,
`cargo test --all-features --locked` (29 tests), and
`cargo test --no-default-features --locked` passed locally. Rust 1.85.0
also passed `cargo check --features rest --locked`,
`cargo check --features interactions --locked`,
`cargo build --release --all-features --locked`, and
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked`.
Stable 1.100.1 passed all-feature Clippy, tests, and
`cargo +stable deny --all-features --locked check advisories licenses sources`.

### Context-menu commands

The REST client can create and update user and message context-menu commands
in guild and global scopes. The verified dispatcher routes these invocation
types by command ID and passes the caller and target as typed IDs.
Tests cover registration payloads, signed dispatch, and a conflicting channel
identity. Live Discord registration remains unverified.

`cargo test --all-features --locked` (58 tests) and all-feature Clippy passed
on Rust 1.85 and stable. The REST-only and interactions-only feature checks,
all-feature release build, formatting, and rustdoc passed on Rust 1.85.

## Phase 05 — Interaction response lifecycle

Command, component, and modal handlers can defer replies. Component handlers can
also defer an update to the source message. The optional interaction-webhook
client handles the original response and follow-up message lifecycle with an
opaque, expiring credential from the signed event. Loopback tests exercise the
defer-to-edit-to-follow-up sequence, rejection of cross-application credentials,
response identity checks, and rate-limit handling. Authenticated Discord
verification requires a configured test application and guild.

At the `7bcf7e5` baseline plus these changes, `cargo test --all-features
--locked` (47 tests) and `cargo clippy --all-targets --all-features --locked
-- -D warnings` passed on Rust 1.85 and stable. Rust 1.85 also passed
`cargo fmt --all -- --check`, `cargo test --no-default-features --locked`,
`cargo check --features interactions --locked`, the all-feature release build,
and warning-free rustdoc. Stable passed `cargo deny --all-features --locked
check advisories licenses sources`.

## Phase 06 — Message components and text-input modals

The interaction feature sends action rows with buttons and string or entity
select menus. The dispatcher authenticates button and select events and modal
submissions before invoking handlers by custom ID. Callbacks can update the
source message or open a text-input modal. Tests exercise the signed command,
button, and modal sequence, entity and text values, callback serialization,
and rejection of duplicate IDs or conflicting actor IDs. The implemented modal
fields are text inputs. Live application checks remain open.

At the `cd18226` baseline plus these changes,
`cargo test --all-features --locked` (32 tests) and
`cargo clippy --all-targets --all-features --locked -- -D warnings`
passed locally on Linux with Rust 1.85.0 and stable 1.100.1. Rust 1.85.0
also passed `cargo fmt --all -- --check`,
`cargo test --no-default-features --locked`, `cargo check --features
interactions --locked`, `cargo build --release --all-features --locked`,
and `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked`.

## Phase 07 — Installation and OAuth2

Talos builds guild and user install links and can set global command
installation types and interaction surfaces. The optional OAuth2 client
implements S256 PKCE authorization, issuer and state validation, code exchange,
token refresh, and an authorized current-user read. Loopback tests exercise
form parameters, scope handling, secret redaction, and rejection of invalid
callbacks. Discord's public authorization metadata confirms S256 and the
supported client authentication methods. A live authorization with a
registered application and real user remains open.

At the `976eec0` baseline plus these changes,
`cargo test --all-features --locked` (37 tests) and
`cargo clippy --all-targets --all-features --locked -- -D warnings`
passed locally on Linux with Rust 1.85.0 and stable 1.100.1. Rust 1.85.0
also passed `cargo fmt --all -- --check`,
`cargo test --no-default-features --locked`, `cargo check --features oauth2
--locked`, `cargo build --release --all-features --locked`, and
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked`.
Stable passed `cargo +stable deny --all-features --locked check advisories licenses sources`.

## Phase 09 — Initial Gateway

The `gateway` feature implements single-shard connection and recovery over
Discord's JSON WebSocket endpoint. Four tests cover a loopback upgrade,
Identify, READY, heartbeat, reconnect, Resume, shutdown, and rejection of
invalid identity, URLs and session state. The live public Discord endpoint
returned a Gateway HELLO over TLS through the environment's existing HTTP
proxy in a separate credential-free smoke test. The environment refused direct
TCP to Discord's Gateway. At that point the Gateway connector used direct
TLS. Authenticated Gateway, REST and HTTP interaction behavior and non-Linux platforms remain
unverified. Sharding, compression and automatic reconnect scheduling remain open.

### Gateway HTTP proxy and message events

The connector now opens HTTP CONNECT tunnels with standard environment proxy
configuration and `NO_PROXY` support. The connection still validates the
Discord host over TLS. Local tests cover the CONNECT request, proxy
authentication and rejection, bypass, and malformed responses.
`Dispatch::message_create` decodes the typed message payload and preserves
raw dispatch access for other events.

At the `7d5ff8b` baseline plus these changes, the actual connector received
a live Discord Gateway HELLO via Cloud's configured HTTP proxy in an
isolated smoke test. The connection used TLS and no bot credentials.
`cargo test --all-features --locked` (43 tests) and
`cargo clippy --all-targets --all-features --locked -- -D warnings` passed on
Linux with Rust 1.85.0 and stable 1.100.1. Rust 1.85.0 also passed
`cargo fetch --locked`, `cargo fmt --all -- --check`,
`cargo test --no-default-features --locked`, `cargo check --features gateway --locked`,
`cargo build --release --all-features --locked`, and
`RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked`.
Stable passed `cargo +stable deny --all-features --locked check advisories licenses sources`.

### Shards and Gateway recovery

Explicit shard discovery includes the shard tuple in Identify, checks READY
against the selected shard, and coordinates the Identify budget and concurrency
buckets across shards that share a REST client. Opt-in bounded backoff resumes
eligible sessions. A fresh Identify requires rediscovery. Local tests cover
bucket timing and quota, shard identity, and recovery classification.
Authenticated multi-shard verification remains open.

At the `a141f5a` baseline plus these changes, `cargo test --all-features --locked`
(50 tests) and all-feature Clippy with warnings denied passed on Rust 1.85
and stable. Rust 1.85 also passed formatting, default-feature tests, the
standalone Gateway feature check, the all-feature release build, and rustdoc.

### Gateway zlib-stream transport

Gateway discovery can opt into zlib-stream. Each socket has its own inflater,
and the decoder assembles fragmented compressed packets with limits on both
input and output. Uncompressed JSON remains the default. Tests cover a
shared inflater, a flush marker split across packets, invalid streams, and
the decompressed size limit.

At the `28d430a` baseline plus these changes, `cargo test --all-features --locked`
(52 tests) and all-feature Clippy with warnings denied passed on Rust 1.85 and
stable. Rust 1.85 also passed formatting, default-feature tests, the Gateway-only
feature check, the all-feature release build, and rustdoc. Stable passed the
locked dependency advisory, license, and source checks. In an isolated smoke
test the actual connector decoded a live compressed Discord Gateway HELLO
through Cloud's HTTP proxy without bot credentials.

### Gateway zstd-stream transport

The optional `gateway-zstd` feature enables `GatewayCompression::ZstdStream`.
The decoder keeps one context per connection and delivers complete WebSocket
messages while the Zstandard frame is still open. The history window and
decompressed message size are both limited to 8 MiB. Tests cover a shared
open frame, invalid input, oversized output, and oversized windows.
The connector also decoded a live zstd-compressed Discord Gateway HELLO
through the Cloud HTTP proxy without using a bot token.

The optional reference decoder uses pinned `zstd-safe` 8.2.0 and
`zstd-sys` 2.1.2 with the legacy decoder feature disabled. The dependency
policy allows BSD-3-Clause for those versions only. Dependency advisory,
license, and source checks passed with the optional feature enabled.

### Typed Gateway dispatches

`Dispatch::typed` decodes message create/delete, channel create/update/delete,
guild member add/update/remove, and guild role create/update/delete. Unknown
event names continue to carry their original JSON in `Dispatch::data`.
Malformed known events return `GatewayError::InvalidPayload`. The loopback
session tests and a decoder regression test pass in the 59-test Linux suite
on Rust 1.85 and stable.

## Transport verification

The working tree based on `696f8e62da234f9bd3d18011ef10698eadbcb90b` passed
these commands locally on Linux with Rust 1.85.0 and stable 1.100.1.

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
cargo test --no-default-features --locked
cargo build --release --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
```

- The all-features run passed 16 unit tests, seven integration tests and one
  compile-fail doc test. The default build passed the seven integration tests
  and the doc test.
- With Rust 1.85.0, `cargo fetch --locked` passed. The independent
  `cargo check --features interactions --locked`,
  `cargo check --features rest --locked`, and
  `cargo check --features gateway --locked` runs passed.
- `cargo +stable deny --all-features --locked check advisories licenses sources`
  passed using cargo-deny 0.22.3. An earlier Ed25519 dependency failed the advisory
  and license checks and was replaced. The license allowlist was retained.
- `git diff --check` and the whitespace checks on new source files passed.
  The checks ran on the checkout of `feat/phase-01-application-core`.
