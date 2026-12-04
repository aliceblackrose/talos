# Talos

Talos is an application-first Discord API library written in Rust. The initial
core models application identity, Discord identifiers and explicitly loaded
credentials without requiring a bot user, Gateway connection or async runtime.

## Status

Phase 01 is an initial implementation, pending compilation and test verification.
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
cargo generate-lockfile
cargo fmt --all -- --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --all-features --locked
cargo build --release --locked
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --locked
```

The initial lockfile must be generated and committed after dependency resolution
and checks on a Rust-enabled environment. CI runs these commands on Linux;
other operating systems are not yet verified.
