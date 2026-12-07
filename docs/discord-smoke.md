# Discord test-guild smoke check

Use a dedicated Discord application installed in a test guild. The example
registers the guild-scoped `/talos-smoke` command, verifies the incoming
Discord signature, sends an ephemeral deferred callback, edits the original
reply, and sends an ephemeral follow-up. Its loopback test uses synthetic
signatures and stops at the webhook worker queue.

Keep credentials in the environment's secret bindings or a private terminal.
The bot token must belong to the supplied application. A 401 from the initial
`GET /api/v10/applications/@me` means Discord rejected the authentication.
Verify or replace the test application's token in the secret store before
retrying. Application ID, public verification key, guild ID, and command ID
identify resources. The bot token and OAuth client secret authenticate requests.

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
Portal to the proxy's public HTTPS `/interactions` URL. Use a proxy that
Discord can reach without an interactive login. Saving the setting verifies
Discord's signed PING and Talos's PONG. Send an unsigned POST to the same URL
and confirm it returns HTTP 401. Run `/talos-smoke` in the test guild and
confirm the ephemeral defer, the edited original, and the ephemeral follow-up.
The worker logs a successful edit and follow-up without logging request bodies.
After the check, stop the adapter and restore the previous endpoint setting
if the test app was configured for another service.

### Set up the public endpoint

For a short test without a public host, run `discord_smoke serve` on your
own computer. In a second terminal, start a trusted HTTPS tunnel that
forwards to `127.0.0.1:8787`. For example, with an installed, authenticated
ngrok client, run `ngrok http --inspect=false 127.0.0.1:8787`. Copy the
forwarding URL that starts with `https://` and append `/interactions`.
The tunnel terminates TLS and handles signed bodies containing short-lived
interaction tokens. Use the dedicated test app, keep request recording off,
and close the tunnel after testing.

For a persistent endpoint on a host you control, point a DNS name at the host, enable HTTPS with a
publicly trusted certificate, and start the adapter on that same host using
the `serve` command above. Configure the existing HTTPS server to forward
`POST /interactions` to `http://127.0.0.1:8787/interactions`. Keep the
adapter bound to loopback. From another machine, send an unsigned request
to your actual public address and check for the adapter's 401 response.

```sh
curl -sS -o /dev/null -w '%{http_code}\n' \
  -H 'Content-Type: application/json' -d '{}' https://YOUR-HOST/interactions
```

Open the test app under **Applications → General Information** in the
[Discord Developer Portal](https://discord.com/developers/applications).
Enter your public HTTPS URL in **Interactions Endpoint URL** and save while
the adapter is running. Discord sends a signed PING before accepting it.
In a text channel in the test guild, invoke `/talos-smoke` and verify the
private edited response and follow-up. An owner-only Cloud preview requires
interactive authentication and cannot receive Discord's callbacks.

## Verify Gateway Identify and Resume

Use the same application ID, bot token, and `TALOS_TEST_GUILD_ID` from
registration. The Gateway example requests the guilds intent, checks that
the test guild appears in READY, drops the first socket, and waits for
Discord to confirm Resume over a second socket. It uses zlib-stream.

```sh
cargo run --locked --features gateway --example gateway_smoke
```

If the network uses a restricted HTTP CONNECT proxy, allow both the initial
Gateway hostname and the regional resume hostname returned by Discord in READY.
On success the example prints `Verified Gateway READY and RESUMED.`
The other transport encodings use the same test-guild checks.

```sh
cargo run --locked --features gateway --example gateway_smoke -- json
cargo run --locked --features gateway-zstd --example gateway_smoke -- zstd
```

## Verify OAuth2 authorization and refresh

In the Developer Portal, open the test app and choose **OAuth2 → Redirects
→ Add Redirect**. Enter `http://127.0.0.1:8788/callback` exactly and save.
Run the example on the computer where you will approve consent in the browser. Load `DISCORD_APPLICATION_ID`. Set `DISCORD_CLIENT_SECRET`
through the secret store for a confidential app. Use public-client mode only
with a Discord application configured for it.

```sh
cargo run --locked --features oauth2 --example oauth_smoke
```

Run this command in a private terminal and open its authorization URL in a
browser on the same machine. Approve the `identify` grant with a test
account. The example checks the signed-in profile before and after refresh
and prints `Verified authorization, profile access, and token refresh.`
Keep the authorization URL and credentials out of shared terminal logs.
Record successful tests and any blockers in the [progress ledger](progress.md).

## Run the local example tests

```sh
cargo test --locked --all-features --examples
```
