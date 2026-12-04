# Architecture

## Decisions for Phase 01

- Application identity is the root abstraction. REST, HTTP interactions and
  Gateway are separate, later transport capabilities.
- A single library crate uses Rust 2024 with proposed MSRV 1.85. Serde is the
  only direct runtime dependency; serde_json is test-only. Dependencies and MSRV
  remain subject to build and security/license review before release.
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
- Public keys are parsed as 32 raw bytes; cryptographic key and signature
  verification are Phase 02 requirements. HTTP startup must reject missing or
  invalid verification keys.
- Errors are typed and do not retain raw credential input. Further error
  categories will be introduced with actual transport behavior.
- No network operations, async runtime, framework or background workers in core.
- Environment-loading integration tests use isolated child test processes to avoid
  modifying process-global variables or exposing inherited credentials.
- Cargo.lock is committed and CI must not resolve replacement versions. The
  CI-only cargo-deny tool checks advisories, dependency licenses and sources.
  MIT, Apache-2.0 and Unicode-3.0 form the initial proposed allowlist; Talos
  remains unpublished without an assigned project license.

## Protocol references

- [Discord API reference](https://docs.discord.com/developers/reference)
- [Receiving and responding to interactions](https://docs.discord.com/developers/interactions/receiving-and-responding)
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
