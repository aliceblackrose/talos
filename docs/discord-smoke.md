# Discord test-guild smoke check

Use a dedicated Discord application installed in a test guild. The example
registers the guild-scoped `/talos-smoke` command, verifies the incoming
Discord signature, sends an ephemeral deferred callback, edits the original
reply, and sends an ephemeral follow-up. Its loopback test uses synthetic
signatures and stops at the webhook worker queue.

## Register the command

Load `DISCORD_APPLICATION_ID` and `DISCORD_BOT_TOKEN` from your secret
store. Set `TALOS_TEST_GUILD_ID` to the installed test guild. Run command
registration as a single operator for this app.

```sh
cargo run --locked --features interaction-webhooks --example discord_smoke -- register
```

Save the command ID printed to stdout as `TALOS_TEST_COMMAND_ID`. A matching
registration is reused. An existing command with the reserved name and a
different definition causes registration to stop.

## Handle signed deliveries

Set `DISCORD_APPLICATION_ID`, `DISCORD_PUBLIC_KEY`, and
`TALOS_TEST_COMMAND_ID` in the server environment. The outbound webhook
calls authenticate with the credential from each signed interaction.

```sh
cargo run --locked --features interaction-webhooks --example discord_smoke -- serve
```

The example serves `POST /interactions` on `127.0.0.1:8787`. For a live test,
use an HTTPS reverse proxy that forwards the signature headers and original
body bytes unchanged. Limit request bodies to 1 MiB and configure connection,
header, body, and request time limits at the proxy. Use a single instance
for this test. Delivery deduplication lives in the server process.

Set the application's Interactions Endpoint URL in the Discord Developer
Portal to the proxy's HTTPS `/interactions` URL. Discord validates it with
a signed PING. Run `/talos-smoke` in the test guild and check that the
original response is edited and a follow-up appears. Both messages are
ephemeral. Record the results in the progress ledger.

## Verify Gateway Identify and Resume

Use the same application ID, bot token, and `TALOS_TEST_GUILD_ID` from
registration. The Gateway example requests the guilds intent, checks that
the test guild appears in READY, drops the first socket, and waits for
Discord to confirm Resume over a second socket. It uses zlib-stream.

```sh
cargo run --locked --features gateway --example gateway_smoke
```

## Verify OAuth2 authorization and refresh

Register `http://127.0.0.1:8788/callback` as an OAuth2 redirect URI for
the test app. Load `DISCORD_APPLICATION_ID`. Set `DISCORD_CLIENT_SECRET`
through the secret store for a confidential app. Discord supports a refresh
without a client secret for apps configured as public clients.

```sh
cargo run --locked --features oauth2 --example oauth_smoke
```

Run this command in a private terminal and open its authorization URL in a
browser on the same machine. Approve the `identify` grant with a test
account. The example checks the signed-in profile before and after refresh
and prints the verification result. Keep the authorization URL and
credentials out of shared terminal logs.

## Run the local example tests

```sh
cargo test --locked --all-features --examples
```
