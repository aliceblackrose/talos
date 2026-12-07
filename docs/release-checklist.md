# Talos v0.1.0 release checklist

Use the [progress ledger](progress.md) for evidence and the
[Discord smoke guide](discord-smoke.md) for live test instructions.

- [x] Confirm Discord API v10, the application-first architecture, and the
  Rust 2024 manifest with core MSRV 1.85, REST MSRV 1.90, and voice MSRV 1.91.
- [x] Confirm the MIT and Apache-2.0 licenses, committed lockfile, and
  `publish = false`.
- [x] Verify the locked feature builds, lint, examples, unit and loopback
  tests, and dependency policy on Linux.
- [x] Verify the Linux release build, rustdoc, and package.
- [x] Verify the CI matrix for `4b1b1e7` on Linux (Rust 1.85, 1.91, and stable),
  Windows (stable), and macOS (stable), including voice on both desktop platforms.
  [CI run](https://github.com/aliceblackrose/talos/actions/runs/47521938843)
- [ ] Verify the same CI matrix for the candidate containing the REST cooldown changes.
- [x] Confirm live bot authentication and matching application identity and public key.
- [ ] Verify command registration in the dedicated guild and signed PING and
  command delivery. Observe the ephemeral defer, edit, and follow-up in Discord.
- [ ] Verify authenticated Gateway READY for the dedicated guild and RESUMED
  after reconnecting.
- [ ] Verify live OAuth authorization, code exchange, profile retrieval,
  token refresh, and matching profile identity after rotation.
- [ ] Verify an authenticated voice join, UDP negotiation, and leave in a dedicated
  voice channel, and encrypted audio with a second participant.
- [x] Review the final diff and package contents for scope, credentials, and
  generated artifacts.
