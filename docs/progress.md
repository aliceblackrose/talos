# Talos v0.1.0 progress ledger

Review opened on December 4, 2026 at `31855a7`. The previous ledger reported
17 of 20 items checked (85%) using implementation and checks on older
revisions. The release checklist applies to this candidate.
[Previous ledger](https://github.com/aliceblackrose/talos/blob/31855a7/docs/progress.md)
· [Release checklist](release-checklist.md)

## Application feature checklist

The feature checks record implementation and local coverage. The
[release checklist](release-checklist.md) tracks platform and live Discord
verification.

- [x] Typed Discord IDs, application identity, and explicit credential loading.
- [x] Signed PING/PONG, slash and context-menu commands, and autocomplete.
- [x] Global and guild application command management and dispatch.
- [x] Buttons, string and entity selects, and text-input modals.
- [x] Deferred acknowledgements, original responses, and follow-up operations.
- [x] REST rate limits, channel message pagination, text writes, and attachments.
- [x] Guild member reads and nicknames, role assignments, and role management.
- [x] Guild and user installation contexts, OAuth2 PKCE, profiles, and refresh.
- [x] Gateway shard selection, Identify quota, heartbeat, Resume, HTTP CONNECT,
  bounded zlib and Zstandard streams, and typed resource dispatches.
- [x] Guild voice state control, Voice Gateway v8, UDP, and DAVE Opus transport.
- [x] Dedicated test-guild examples for signed delivery, Gateway, OAuth2, and voice.

## Baseline

- Linux Rust 1.85.0 passed `cargo fetch --locked`,
  `cargo fmt --all -- --check`, `cargo test --all-features --locked` (61 tests),
  and `cargo test --no-default-features --locked` (8 tests).
- GitHub Actions passed Linux Rust 1.85 and stable, Windows stable, and macOS
  stable at [`31855a7`](https://github.com/aliceblackrose/talos/actions/runs/47455890004).
- Reviewed open [PR #3](https://github.com/aliceblackrose/talos/pull/3) at
  `9b4d4ab`. Reused the full-quota rule and idle lifetime. The candidate tracks
  local discovery expiry independently of the Discord reset and preserves
  consumed quota across idle refreshes and stale responses.

## Subsystem review

| Subsystem | Implementation and local evidence |
| --- | --- |
| Core | Nonzero typed IDs retain all snowflake bits and serialize to strings. Compile-fail and integration tests cover type separation, credential redaction, identity, and explicit environment loading. |
| HTTP interactions | Signed fixtures cover PING, slash and context commands, autocomplete, components, modals, actor mismatch, tampering, expiry, and application mismatch. New fixtures cover valid nested options and rejection of malformed option shapes and values before dispatch. |
| Webhooks | Loopback tests cover the deferred acknowledgement lifecycle, original and follow-up routes, application binding, expiry, mention controls, identity checks, and cooldowns. The smoke adapter test verifies a synthetic signed PING and a single queued delivery across repeated requests. |
| REST | Loopback tests cover command scopes and resource IDs, messages and cursors, uploads, members and roles, redirects, concurrent calls, response limits, and rate limits. New tests cover command kind before PATCH, server retry timing, and a dropped response after POST without replay. |
| Installation and OAuth2 | Local tests cover install links, PKCE, issuer, state, expiry, public and confidential requests, scope narrowing, refresh rotation, malformed scope responses, and callback parsing. Discord authorization metadata confirms S256, issuer `https://discord.com`, and client authentication methods. |
| Gateway | Deterministic reservations and loopback WebSockets cover quota, buckets, stale discovery, shard identity, Identify, READY, heartbeats, Resume, and cleanup. Tests also cover HTTP CONNECT, bypass, Gateway URL validation including invalid ports, raw and typed dispatches, and bounded zlib and Zstd decoding. |
| Packaging and CI | The candidate retains the feature graph, lockfile, MSRV, synchronous REST, and runtime-independent Gateway. CI checks isolated feature builds, verifies Cargo packaging on stable Linux, and pins checkout to a release using Node.js 24. |

Protocol sources are linked in the [architecture guide](architecture.md).

## December 4 candidate gates

The Linux review passed locked fetch, formatting, and all-feature Clippy.
All-feature tests passed on Rust 1.85.0 and stable 1.100.1 (69 tests).
On Rust 1.85.0, the no-default-features suite passed (9 tests), the example
suite passed (3 tests), and all isolated feature checks passed.
The pinned cargo-deny 0.22.3 passed advisories, licenses, and sources on stable.
The Rust 1.85.0 release build, warning-free rustdoc, and crate packaging
also passed. The crate contained both licenses, the expected sources and
examples, and a byte-identical copy of the committed lockfile. Review found
no configured credential values or generated build files in the archive.

```sh
cargo fetch --locked
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
cargo test --no-default-features --locked
cargo test --examples --all-features --locked
cargo check --no-default-features --locked
for feature in interactions interaction-webhooks rest oauth2 gateway gateway-zstd; do
    cargo check --no-default-features --features "$feature" --locked
done
cargo build --release --all-features --locked
RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --all-features --locked
cargo deny --all-features --locked check advisories licenses sources
cargo package --all-features --locked
git diff --check
```

The branch workflow reports exact results by revision, including release
build, rustdoc, and package verification. Match the run's head SHA to the
candidate revision before using it as release evidence.
[Candidate CI](https://github.com/aliceblackrose/talos/actions/workflows/ci.yml?query=branch%3Afeat%2Ftalos-v0.1.0-rc)

## Live verification

- [ ] Accepted test-app credentials. The Cloud bindings supplied application
  ID, public key, bot token, and guild ID. Discord returned HTTP 401 to both
  examples at `GET /api/v10/applications/@me`, and independent read-only HTTP
  requests to `/applications/@me` and `/users/@me` also returned 401.
- [ ] Command registration and signed delivery. Registration stopped at the
  identity check. No test command ID or public HTTPS endpoint was available in
  Cloud. Synthetic signed fixtures cover PING and deferred acknowledgement.
  The running example rejected an unsigned loopback POST with HTTP 401 and
  an unsupported GET with HTTP 404.
- [ ] Authenticated Gateway Identify and Resume. The example stopped at REST
  authentication before connecting to the Gateway. Live compression variants
  and shard coordination remain unverified.
- [ ] OAuth consent, profile read and refresh. A private interactive terminal,
  an authorized test account, and a registered loopback redirect are required.
  Cloud had no injected client secret for confidential mode. Public-client
  mode also requires compatible Discord application settings.

## Guild voice · December 5, 2026

The optional `voice` feature implements guild voice state control, Voice
Gateway v8, UDP discovery, and sending and receiving DAVE-encrypted Opus.
Loopback tests cover main Gateway join and leave, Voice Gateway sequence
acknowledgements and Resume, and preserved RTP state. Independent OpenMLS
members exercise Commit, Welcome, and bidirectional encrypted Opus. The
tests also cover both transport ciphers, RTP extensions, packet tampering,
replay rejection, counter wrap, and repeated DAVE transitions.

The voice feature builds with Rust 1.91 and Cargo. On Linux the voice smoke
example linked as a static PIE for `x86_64-unknown-linux-musl` with `rust-lld`
and the C and C++ compiler paths disabled. The isolated voice dependency
graphs for Linux, Windows, and macOS contain no native build dependencies.
The shared Rustls TLS transport requires Rust 1.90 for the REST and main
Gateway features. The core and signed interactions still pass on Rust 1.85
with `cargo test --features interactions --locked`.

The Rust 1.91 musl test run passed 55 tests using the bundled Rust linker.
Discord's public Gateway discovery endpoint returned HTTP 200 over the Rustls
transport. On stable Rust 1.100.1, the 77 all-feature tests, optimized build,
Clippy, rustdoc, and cargo-deny advisories, licenses, and sources passed.

- [ ] Verify against an authenticated Discord voice channel. The environment's
  bot token failed the earlier authenticated Discord requests and no test
  voice channel was configured. See the [voice smoke guide](voice.md).
- [x] Run the voice tests on Windows and macOS at `4b1b1e7`.
  [GitHub Actions run 47521938843](https://github.com/aliceblackrose/talos/actions/runs/47521938843)

## December 6, 2026 verification

GitHub Actions passed the full matrix for the merged baseline `4b1b1e7`.
The Linux jobs covered Rust 1.85.0 with interactions, Rust 1.91.0 with
voice and a Rust-linked musl build, and stable with all features.
Windows and macOS passed the stable all-feature suites, including voice.
The dependency policy and stable Linux package jobs also passed.
[GitHub Actions run 47521938843](https://github.com/aliceblackrose/talos/actions/runs/47521938843)

Release candidate `893c500` passed the same five platform and toolchain jobs,
including Windows and macOS release builds, and the dependency policy job.
[GitHub Actions run 47759592328](https://github.com/aliceblackrose/talos/actions/runs/47759592328)

Discord returned HTTP 200 for public Gateway discovery and HTTP 401 on
both `/api/v10/applications/@me` and `/api/v10/users/@me` with the
configured test bot token. Talos's Gateway smoke example received the same
401 during REST discovery. The Cloud environment had no OAuth client secret,
configured voice channel, or public HTTPS interactions endpoint.

The library decoded live Gateway HELLO over TLS in JSON, zlib-stream, and
Zstandard modes. Discord's public OAuth discovery document confirmed S256
PKCE and the issuer parameter. These checks used public endpoints.
[Discord smoke guide](discord-smoke.md)

Local Linux verification passed 79 all-feature tests, nine core-only tests,
and three example tests on Rust 1.100.1. Rust 1.85.0 passed 22 tests with
interactions. Rust 1.91.0 passed 57 tests with voice on
`x86_64-unknown-linux-musl` and linked the voice smoke example with
`rust-lld` with the C and C++ tool paths disabled.

The verified Linux package contained both licenses, all four smoke examples,
and a byte-identical lockfile. The archive review found no bound Discord
values or generated build files.
[Performance comparison](performance.md#comparison-with-4b1b1e7)

```sh
cargo fetch --locked
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
cargo test --no-default-features --locked
cargo test --examples --all-features --locked
for feature in interactions interaction-webhooks rest oauth2 gateway gateway-zstd voice; do
    cargo check --no-default-features --features "$feature" --locked
done
cargo build --release --all-features --locked
RUSTDOCFLAGS='-D warnings' cargo doc --no-deps --all-features --locked
cargo deny --all-features --locked check advisories licenses sources
cargo package --all-features --locked --allow-dirty
cargo +1.85.0 test --features interactions --locked
cargo +1.85.0 clippy --all-targets --features interactions --locked -- -D warnings
RUSTFLAGS='-C linker=rust-lld -C link-self-contained=yes' \
    cargo +1.91.0 test --target x86_64-unknown-linux-musl --features voice --locked
cargo test --locked --features gateway-zstd --lib live_gateway_hello -- --ignored --nocapture
```
