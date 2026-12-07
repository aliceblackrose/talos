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
- [x] Verify the same CI matrix for the REST cooldown changes in `099d8cd`.
  [Candidate CI run](https://github.com/aliceblackrose/talos/actions/runs/47761904584)
- [x] Confirm live bot authentication and matching application identity and public key.
- [x] Register or reuse the guild-scoped smoke command in the dedicated guild.
- [ ] Verify signed PING and command delivery. Observe the ephemeral defer, edit,
  and follow-up in Discord.
- [x] Verify authenticated Gateway READY for the dedicated guild.
- [ ] Verify RESUMED after reconnecting to Discord's regional Gateway.
- [ ] Verify live OAuth authorization, code exchange, profile retrieval,
  token refresh, and matching profile identity after rotation.
- [ ] Verify an authenticated voice join, UDP negotiation, and leave in a dedicated
  voice channel, and encrypted audio with a second participant.
- [x] Review the final diff and package contents for scope, credentials, and
  generated artifacts.
