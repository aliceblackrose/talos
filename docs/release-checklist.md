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
- [x] Verify the baseline `4b1b1e7` CI matrix on Linux (Rust 1.85 with
  interactions, Rust 1.91 with voice, and stable with all features), Windows
  (stable), and macOS (stable).
  [GitHub Actions run 47521938843](https://github.com/aliceblackrose/talos/actions/runs/47521938843)
- [x] Verify the same CI matrix for release candidate `893c500`.
  [GitHub Actions run 47759592328](https://github.com/aliceblackrose/talos/actions/runs/47759592328)
- [x] Verify live public Gateway HELLO in JSON, zlib-stream, and Zstandard.
  [Gateway smoke guide](discord-smoke.md#verify-gateway-identify-and-resume)
- [ ] Verify command registration in the dedicated guild and signed PING and
  command delivery. Observe the ephemeral defer, edit, and follow-up in Discord.
- [ ] Verify authenticated Gateway READY for the dedicated guild and RESUMED
  after reconnecting.
- [ ] Verify live OAuth authorization, code exchange, profile retrieval,
  token refresh, and matching profile identity after rotation.
- [ ] Verify authenticated guild voice join, UDP negotiation, and leave.
  Check DAVE-encrypted audio in both directions with a second test participant.
  [Voice smoke guide](voice.md)
- [x] Review the final diff and package contents for scope, credentials, and
  generated artifacts.
