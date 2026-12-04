# Progress ledger

## Phase 01 — Application core

Status: implemented in source; **not yet build-verified**.

| Acceptance criterion | Evidence | Status |
| --- | --- | --- |
| Cargo configuration | Cargo.toml | Implemented; resolution pending |
| Typed resource IDs | src/id.rs | Implemented |
| Application identity | src/application.rs | Implemented |
| Credential parsing and redaction | src/credentials.rs | Implemented |
| Categorized errors | src/error.rs | Implemented |
| Wire serialization and malformed input tests | tests/application_core.rs | Written; not executed |
| Type separation | compile-fail doc test | Written; not executed |
| Documentation | README.md, docs/architecture.md | Written |
| CI quality gates | .github/workflows/ci.yml | Configured; results pending |
| Reproducible dependency resolution | Cargo.lock | Blocked; not generated |

## Validation evidence

- Inspected main: only AGENTS.md; no prior implementation, manifests, CI or tests.
- Checked availability using `command -v cargo` and `command -v rustc`: neither
  executable was found in the implementation environment.
- Local formatting, compilation, Clippy, tests, release build and documentation: not run.
- GitHub Actions run 47424672115: dependency resolution succeeded on both Rust
  1.85.0 and stable; formatting failed on both, so all later gates were skipped.
  Applied the reported rustfmt corrections; follow-up CI pending.
- Dependency security/license checks: not run.
- Live Discord integration: out of scope for Phase 01. No credentials used.

## Exit gates

Generate and commit Cargo.lock; pass all CI gates on Rust 1.85 and stable;
review dependency licenses/advisories and the resulting diff. Add deterministic
environment-loading tests (including missing variables, invalid Unicode and
malformed configuration) before marking Phase 01 verified. Windows/macOS and
real Discord integration remain unverified; do not start dependent transport
implementation until the core gates pass.

## Phase 02 — Signed HTTP interactions

Pending Phase 01 exit gates. First vertical slice: verify signed raw HTTP
requests, reject wrong application IDs and malformed payloads, respond to PING,
and return one valid application command response.
