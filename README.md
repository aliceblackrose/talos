# Talos

Talos is an application-first Discord API library written in Rust. The initial
core models application identity, Discord identifiers and explicitly loaded
credentials without requiring a bot user, Gateway connection or async runtime.

## Status

Phase 01 core passed its initial Linux build and test gates; the locked dependency
and environment regression gates are tracked in the progress ledger.
It is not a working Discord network client yet. See [the progress ledger](docs/progress.md)
and [architecture decisions](docs/architecture.md).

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

## Development

Proposed minimum supported Rust version: 1.85 (edition 2024). Install Cargo,
rustfmt and Clippy through the normal Rust toolchain. Run:

```sh
cargo fetch --locked
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
cargo build --release --locked
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
```

The committed Cargo.lock is required by CI. Do not regenerate it during normal
builds. To run dependency advisory, license and source checks, install the
pinned CI tool on stable Rust and run:

```sh
cargo install cargo-deny --version 0.22.3 --locked
cargo deny --locked check advisories licenses sources
```

The dependency license allowlist is a proposed policy for this private crate,
not a license grant for Talos itself. CI runs on Linux; other operating systems
are not yet verified.
