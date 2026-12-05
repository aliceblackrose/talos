# Talos v0.1.0 release checklist

Use the [progress ledger](progress.md) for evidence and the
[Discord smoke guide](discord-smoke.md) for live test instructions.

- [x] Confirm Discord API v10, the application-first architecture, and the
  Rust 2024 manifest with MSRV 1.85.
- [x] Confirm the MIT and Apache-2.0 licenses, committed lockfile, and
  `publish = false`.
- [x] Verify the locked feature builds, lint, examples, unit and loopback
  tests, and dependency policy on Linux.
- [x] Verify the Linux release build, rustdoc, and package.
- [ ] Verify the candidate CI matrix on Linux (Rust 1.85 and stable), Windows
  (stable), and macOS (stable).
- [ ] Verify command registration in the dedicated guild and signed PING and
  command delivery. Observe the ephemeral defer, edit, and follow-up in Discord.
- [ ] Verify authenticated Gateway READY for the dedicated guild and RESUMED
  after reconnecting.
- [ ] Verify live OAuth authorization, code exchange, profile retrieval,
  token refresh, and matching profile identity after rotation.
- [x] Review the final diff and package contents for scope, credentials, and
  generated artifacts.
