# Changelog

## 0.1.0 release candidate

- Add typed Discord API v10 resource IDs, explicit application identity, and
  separate credential loading with redacted debug output.
- Verify signed HTTP interactions and handle slash commands, context menus,
  autocomplete, buttons, selects, and text-input modals. Support deferred
  acknowledgements and original-message and follow-up webhooks.
- Provide synchronous REST for application commands, messages, attachments,
  members and roles. Honor Discord's retry timing and verify command type
  before sending an update.
- Provide installation links and OAuth2 authorization-code grants with S256
  PKCE, issuer and state checks, token refresh, and current-user retrieval.
- Provide an executor-independent Gateway with shard coordination, bounded
  Resume, an HTTP CONNECT proxy, typed dispatches, zlib-stream, and optional
  zstd-stream. Accept a full idle Identify quota and preserve reservations
  across concurrent discovery and local expiry. Reject malformed Gateway ports.
- Exercise each optional Cargo feature in CI and verify the locked package.
  Rust 1.85 and edition 2024 are supported.

See the [release checklist](docs/release-checklist.md) for current verification.
