# Progress ledger

## Phase 01 — Application core

Status: initial core verified on Linux; locked dependency and environment
regression gates added, follow-up verification pending.

| Acceptance criterion | Evidence | Status |
| --- | --- | --- |
| Cargo configuration | Cargo.toml | Verified on Linux |
| Typed resource IDs | src/id.rs | Verified by initial CI |
| Application identity | src/application.rs | Verified by initial CI |
| Credential parsing and redaction | src/credentials.rs | Verified by initial CI |
| Categorized errors | src/error.rs | Verified by initial CI |
| Wire serialization and malformed input tests | tests/application_core.rs | Six tests passed in initial CI |
| Type separation | compile-fail doc test | Passed in initial CI |
| Environment loading | tests/environment.rs | Eleven isolated cases written; pending CI |
| Documentation | README.md, docs/architecture.md | Updated; initial rustdoc passed |
| Reproducible dependency resolution | Cargo.lock | Recovered from successful Rust 1.85 CI; locked rerun pending |
| Advisory, license and source checks | deny.toml, CI | Configured; pending execution |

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
- Follow-up environment tests, locked CI, and
  `cargo deny --locked check advisories licenses sources`: pending.
- Live Discord integration: out of scope for Phase 01. No live credentials used.

## Exit gates

Pass locked CI and dependency checks, inspect the final diff and record
results. Linux is the initial verification platform; Windows/macOS are not
yet verified. The project remains private and unpublished; a distribution
license and packaging are deferred until release scope is authorized.

## Phase 02 — Signed HTTP interactions

Pending Phase 01 exit gates. First vertical slice: verify signed raw HTTP
requests, reject wrong application IDs and malformed payloads, respond to PING,
and return one valid application command response.
