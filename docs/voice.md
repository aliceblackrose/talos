# Guild voice

Enable Talos's `voice` Cargo feature on Rust 1.91 or newer. It enables the
main `gateway` feature and builds with Rust and Cargo using the target's
normal linker. DAVE uses OpenMLS with the Rind Rust crypto provider. The
Gateway and REST use Rustls and verify certificates against the platform's
trust store.

Talos supports Discord Voice Gateway v8, connected UDP, and bidirectional
Opus audio for guild voice channels.
The voice WebSocket uses the main Gateway's HTTP CONNECT proxy support. UDP
requires a direct path to Discord.

## Join and run

1. Discover the main Gateway with `Intents::GUILDS.union(Intents::GUILD_VOICE_STATES)`.
   Create `Gateway::voice_control()` and pass the receiver to
   `Gateway::run_with_voice`. Keep the main Gateway running alongside the
   voice session.
2. Read the bot user from `Dispatch::ready_user_id`. Create a `VoiceJoin`
   with that user, the guild and channel, and the latest dispatch sequence.
   Call `VoiceControl::join` and feed the subsequent dispatches to
   `VoiceJoin::observe`. It yields `VoiceConnectionInfo` when Discord
   supplies the matching state and server updates. Keep one join or move
   outstanding per guild. Keep raw dispatches out of logs because they
   can include voice tokens.
3. Construct a `VoiceSession` from those credentials, create its
   `audio_control` pair, and drive `VoiceSession::run` with the receiver
   and a `ResumePolicy`. The callback receives `VoiceEvent::Ready` after
   UDP negotiation and `VoiceEvent::EncryptionReady` when the DAVE group
   has media keys. A bot alone in a channel can reach `Ready` while it
   waits for another participant to form a DAVE group.
4. After `EncryptionReady`, enqueue 48 kHz stereo Opus with `VoiceAudio::send_opus`.
   Give the duration in samples per channel, such as 960 for 20 ms.
   Talos paces frames and sets speaking state. When the source has finished,
   call `finish_speaking` to queue the Discord silence tail and clear
   speaking state. Queue operations return `VoiceError::QueueFull` when
   producers outrun the session.
5. Receive authenticated packets through `VoiceEvent::Audio`. Each packet
   carries the user ID, SSRC, sequence, timestamp, and Opus payload in arrival
   order. Use the RTP fields for jitter buffering. The application owns
   codecs, mixing, audio devices, and packet-loss handling.
6. To leave, stop the voice run through `VoiceAudio::disconnect` and send
   `VoiceControl::leave` on the main Gateway. For a channel move or an
   invalidated voice session, collect new credentials and build a new
   `VoiceSession`. Recoverable Voice Gateway disconnects can resume with
   their UDP and encryption state intact. To recover the main Gateway,
   create a new voice-control pair for each run.

Talos requires DAVE v1 for media and negotiates Discord's AES-256-GCM or
XChaCha20-Poly1305 RTP-size transport mode. Discord supplies the session key
for the UDP transport. OpenMLS handles the group transitions, and Talos
uses the OpenMLS exporter to derive the inner Opus frame keys.
[Discord Voice Connections](https://docs.discord.com/developers/topics/voice-connections) ·
[DAVE protocol](https://daveprotocol.com/)

## Test guild

Install the bot in a dedicated test guild and grant it View Channel, Connect,
and Speak in an ordinary voice channel. Configure the credentials in your
local environment and set `TALOS_TEST_GUILD_ID` and
`TALOS_TEST_VOICE_CHANNEL_ID`. Run the join and leave smoke test.

```sh
cargo run --locked --features voice --example voice_smoke
```

The example verifies an authenticated join, UDP negotiation, and the main
Gateway's leave confirmation. An application can verify encryption and audio
by keeping the voice session running with a second participant and sending
and receiving Opus after `EncryptionReady`.
