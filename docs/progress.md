# Talos v0.1.0 progress ledger

Review opened on December 4, 2026 at `31855a7`. The previous ledger reported
17 of 20 items checked (85%) using implementation and checks on older
revisions. The release checklist applies to this candidate.
[Previous ledger](https://github.com/aliceblackrose/talos/blob/31855a7/docs/progress.md)
· [Release checklist](release-checklist.md)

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

## Candidate gates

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

## Live verification · December 4, 2026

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
- [x] The Windows and macOS all-feature jobs passed at `4b1b1e7`.

## Candidate review · December 7, 2026

The [CI run for `4b1b1e7`](https://github.com/aliceblackrose/talos/actions/runs/47521938843)
passed all six jobs, including dependency policy, Linux core and voice MSRV
jobs, and all-feature Windows and macOS tests. All six [candidate CI jobs](https://github.com/aliceblackrose/talos/actions/runs/47761904584)
also passed for the REST changes at `099d8cd`.

Discord accepted the configured bot token at `GET /applications/@me`.
The ID and verification key matched the configured application. The first
`discord_smoke register` run returned HTTP 403 (50001, Missing Access) and
the first Gateway READY omitted the configured guild. After the test-guild
setup was updated, `discord_smoke register` returned the guild command ID.
The zlib `gateway_smoke` authenticated, found the guild in READY, and attempted
Resume. HTTP CONNECT to `gateway-us-east1-c.discord.gg:443` returned 403.

The configured guild has a dedicated voice channel named `test`. Running
`voice_smoke` with that channel's ID reached Discord's assigned media host.
The proxy rejected CONNECT to two assigned Dallas media hosts on port 2096
with 403. UDP negotiation and DAVE audio remain unverified on Discord.

The local adapter started with the registered command ID and rejected an
unsigned POST with HTTP 401. The application lookup reported no interactions endpoint. Live signed PING,
command delivery, deferred edit, and follow-up require a Discord-reachable
HTTPS route and command invocation in the dedicated guild. OAuth still needs
a registered loopback redirect and test-account consent.

The REST candidate passed the Linux commands in **Candidate gates** above on
Rust 1.100.1, with the isolated feature loop extended to include `voice`.
The all-feature suite passed 78 tests, the example suite passed three, and
the core-only suite passed nine. The Rust 1.85.0 interaction build passed
22 tests with `cargo +1.85.0 test --locked --features interactions`. All four
manual release benchmarks ran. See the [paired measurements](performance.md#rest-cooldown-comparison-with-4b1b1e7).

Package verification used `cargo package --allow-dirty --all-features --locked`
to include the working tree changes. The archive contains 67 files.

### Live retry after the network update

The release `gateway_smoke` completed against the dedicated guild and printed
`Verified Gateway READY and RESUMED.` The release `voice_smoke` reached media
host assignment on two attempts. The proxy returned HTTP 403 for CONNECT to
`c-dfw14-d047c462.discord.media:443` and `c-dfw05-105b6ea9.discord.media:2096`
before UDP negotiation. Join and leave confirmation and encrypted audio
remain open on the release checklist.
