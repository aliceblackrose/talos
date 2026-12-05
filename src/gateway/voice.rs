//! Discord Voice Gateway v8 and bidirectional, DAVE-encrypted Opus audio.

mod control;
mod e2ee;
mod media;
#[cfg(test)]
mod tests;
mod wire;

pub(super) use control::commands;
pub use control::{VoiceCommands, VoiceConnectionInfo, VoiceControl, VoiceJoin, VoiceState};

use std::{
    fmt,
    future::pending,
    ops::ControlFlow,
    pin::pin,
    time::{Duration, Instant},
};

use async_channel::{Receiver, Sender, bounded};
use async_io::Timer;
use futures_util::{
    future::{Either, select},
    io::{AsyncRead, AsyncWrite},
};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::{Value, json};
use soketto::connection::Sender as WebSocketSender;
use zeroize::Zeroizing;

use super::{GatewayError, ResumePolicy, socket::Connection};
use crate::UserId;
use control::queue_error;
use e2ee::{DAVE_VERSION, Encryption, SILENCE};
use media::{MAX_DATAGRAM, MAX_OPUS_BYTES, Transport, Udp};
use wire::{IncomingMessage, Outgoing};

const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(20);
const DISCOVERY_INTERVAL: Duration = Duration::from_secs(1);
const DISCOVERY_ATTEMPTS: u8 = 4;
const UDP_KEEPALIVE: Duration = Duration::from_secs(5);
const AUDIO_QUEUE: usize = 32;
const MAX_SOURCES: usize = 512;
const RATE: u64 = 48_000;

/// Voice control, transport, or negotiation error with credentials omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoiceError {
    WrongShard,
    QueueFull,
    QueueClosed,
    InvalidEndpoint,
    InvalidPayload,
    InvalidOpus,
    UnsupportedEncryption,
    UnsupportedDave(u16),
    Encryption,
    NonceExhausted,
    Randomness,
    Transport,
    Udp,
    TimedOut,
    HeartbeatTimeout,
    Signalling,
    Closed(Option<u16>),
    FreshJoinRequired,
    Gateway(GatewayError),
}

impl fmt::Display for VoiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongShard => f.write_str("the guild belongs to another Gateway shard"),
            Self::QueueFull => f.write_str("the voice command queue is full"),
            Self::QueueClosed => f.write_str("the voice command queue is closed"),
            Self::InvalidEndpoint => f.write_str("invalid Discord Voice Gateway endpoint"),
            Self::InvalidPayload => f.write_str("invalid Discord voice payload"),
            Self::InvalidOpus => f.write_str("invalid Opus packet size or 48 kHz frame duration"),
            Self::UnsupportedEncryption => {
                f.write_str("no supported Discord voice transport cipher")
            }
            Self::UnsupportedDave(version) => {
                write!(f, "unsupported Discord DAVE version {version}")
            }
            Self::Encryption => f.write_str("Discord voice encryption failed"),
            Self::NonceExhausted => f.write_str("the voice transport key exhausted its nonces"),
            Self::Randomness => f.write_str("could not initialize voice packet counters"),
            Self::Transport => f.write_str("Discord Voice Gateway transport failed"),
            Self::Udp => f.write_str("Discord voice UDP operation failed"),
            Self::TimedOut => f.write_str("Discord voice operation timed out"),
            Self::HeartbeatTimeout => {
                f.write_str("Discord Voice Gateway did not acknowledge a heartbeat")
            }
            Self::Signalling => {
                f.write_str("Discord voice negotiation write had an uncertain outcome")
            }
            Self::Closed(code) => write!(f, "Discord Voice Gateway closed ({code:?})"),
            Self::FreshJoinRequired => f.write_str("a fresh main Gateway voice join is required"),
            Self::Gateway(error) => {
                write!(f, "could not establish the Discord Voice Gateway: {error}")
            }
        }
    }
}

impl std::error::Error for VoiceError {}

pub type VoiceResult<T> = Result<T, VoiceError>;

/// One authenticated and end-to-end decrypted Opus packet, in arrival order.
/// The application can use the RTP fields for jitter buffering and gap handling.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OpusPacket {
    pub user_id: UserId,
    pub ssrc: u32,
    pub sequence: u16,
    pub timestamp: u32,
    pub opus: Vec<u8>,
}

impl fmt::Debug for OpusPacket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpusPacket")
            .field("user_id", &self.user_id)
            .field("ssrc", &self.ssrc)
            .field("sequence", &self.sequence)
            .field("timestamp", &self.timestamp)
            .field("opus_bytes", &self.opus.len())
            .finish()
    }
}

/// Notifications from a voice session. Keep callbacks short so the Voice
/// Gateway can continue processing heartbeat and media traffic.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoiceEvent {
    /// UDP transport is available. Audio waits for an active DAVE group.
    Ready {
        ssrc: u32,
    },
    /// The active DAVE group now has media keys.
    EncryptionReady,
    /// An existing Voice Gateway session resumed with its UDP transport intact.
    Resumed,
    Speaking {
        user_id: UserId,
        ssrc: u32,
        flags: u32,
    },
    Disconnected(UserId),
    Audio(OpusPacket),
}

/// A bounded sender for Opus frames. Dropping all handles ends the voice run.
#[derive(Clone)]
pub struct VoiceAudio {
    frames: Sender<AudioCommand>,
    stop: Sender<()>,
}

/// The receiving half of a voice-audio pair, consumed by one voice run.
pub struct VoiceAudioCommands {
    frames: Receiver<AudioCommand>,
    stop: Receiver<()>,
}

enum AudioCommand {
    Packet(Vec<u8>, u16),
    FinishSpeaking,
}

impl VoiceAudio {
    /// Queues a complete encoded Opus packet. `samples` is the 48 kHz sample
    /// count per channel. A 20 ms packet contains 960 samples per channel.
    /// The session paces queued packets by duration.
    pub fn send_opus(&self, opus: Vec<u8>, samples: u16) -> VoiceResult<()> {
        if opus.is_empty()
            || opus.len() > MAX_OPUS_BYTES
            || !(120..=5760).contains(&samples)
            || samples % 120 != 0
        {
            return Err(VoiceError::InvalidOpus);
        }
        self.frames
            .try_send(AudioCommand::Packet(opus, samples))
            .map_err(queue_error)
    }

    /// Queues five 20 ms silence frames followed by a speaking-off update.
    pub fn finish_speaking(&self) -> VoiceResult<()> {
        self.frames
            .try_send(AudioCommand::FinishSpeaking)
            .map_err(queue_error)
    }

    /// Ends the Voice Gateway run. Use [`VoiceControl::leave`] to leave the guild channel.
    pub fn disconnect(&self) {
        self.stop.close();
        self.frames.close();
    }
}

/// An executor-independent guild voice session. Drive [`Self::run`] while the
/// main Gateway session stays connected. Use fresh credentials for each move.
pub struct VoiceSession {
    info: VoiceConnectionInfo,
    e2ee: Encryption,
    media: Option<Media>,
    sources: std::collections::HashMap<u32, UserId>,
    sequence: Option<u16>,
    attempted_identify: bool,
}

struct Media {
    udp: Udp,
    phase: MediaPhase,
    next_audio: Instant,
    keepalive: Instant,
    speaking: bool,
    silence_left: u8,
}

enum MediaPhase {
    Discovery { due: Instant, sent: u8 },
    SelectProtocol,
    Ready(Transport),
}

struct RunState {
    deadline: Option<Instant>,
    heartbeat: Option<Heartbeat>,
    resume: bool,
    connected: bool,
    encryption_announced: bool,
}

struct Heartbeat {
    interval: Duration,
    due: Instant,
    nonce: u64,
    awaiting: bool,
}

impl VoiceSession {
    pub fn new(info: VoiceConnectionInfo) -> VoiceResult<Self> {
        let e2ee = Encryption::new(&info)?;
        Ok(Self {
            info,
            e2ee,
            media: None,
            sources: std::collections::HashMap::new(),
            sequence: None,
            attempted_identify: false,
        })
    }

    /// Creates a bounded, caller-owned queue for one voice run.
    pub fn audio_control(&self) -> (VoiceAudio, VoiceAudioCommands) {
        let (frames, receiver) = bounded(AUDIO_QUEUE);
        let (stop, stop_receiver) = bounded(1);
        (
            VoiceAudio { frames, stop },
            VoiceAudioCommands {
                frames: receiver,
                stop: stop_receiver,
            },
        )
    }

    /// Runs voice negotiation, audio traffic, and bounded Voice Gateway Resume.
    /// Returning `Break` or disconnecting through the audio handle closes the
    /// Voice WebSocket. An invalid session requires a new main Gateway join.
    pub async fn run(
        &mut self,
        commands: VoiceAudioCommands,
        policy: ResumePolicy,
        mut handle: impl FnMut(VoiceEvent) -> ControlFlow<()>,
    ) -> VoiceResult<()> {
        let mut delays = policy.delays();
        loop {
            let resume = self.resumable();
            if !resume && self.attempted_identify {
                return Err(VoiceError::FreshJoinRequired);
            }
            let result = async {
                let mut connection = Connection::connect_endpoint(
                    &self.info.endpoint.host,
                    self.info.endpoint.port,
                    "/?v=8",
                    wire::MAX_MESSAGE,
                )
                .await
                .map_err(wire::connect_error)?;
                self.drive(&mut connection, &commands, resume, &mut handle)
                    .await
            }
            .await;
            match result {
                Err(error) if self.resumable() && can_resume(error) => {
                    let Some(delay) = delays.next() else {
                        self.media = None;
                        return Err(error);
                    };
                    let deadline = Instant::now()
                        .checked_add(delay)
                        .ok_or(VoiceError::TimedOut)?;
                    if matches!(
                        select(Timer::at(deadline), pin!(commands.stop.recv())).await,
                        Either::Right(_)
                    ) {
                        self.media = None;
                        return Ok(());
                    }
                }
                result => {
                    self.media = None;
                    return result;
                }
            }
        }
    }

    async fn begin_discovery(&mut self, udp: Udp) -> VoiceResult<()> {
        udp.discover().await?;
        let now = Instant::now();
        self.media = Some(Media {
            udp,
            phase: MediaPhase::Discovery {
                due: now + DISCOVERY_INTERVAL,
                sent: 1,
            },
            next_audio: now,
            keepalive: now + UDP_KEEPALIVE,
            speaking: false,
            silence_left: 0,
        });
        Ok(())
    }

    fn resumable(&self) -> bool {
        self.media
            .as_ref()
            .is_some_and(|media| matches!(media.phase, MediaPhase::Ready(_)))
    }

    async fn drive<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        connection: &mut Connection<S>,
        commands: &VoiceAudioCommands,
        resume: bool,
        handle: &mut impl FnMut(VoiceEvent) -> ControlFlow<()>,
    ) -> VoiceResult<()> {
        if commands.stop.is_closed() {
            return wire::close(&mut connection.sender).await;
        }
        let mut start = json!({"server_id": self.info.guild, "session_id": self.info.session_id.as_str(),
            "token": self.info.token.as_str()});
        if resume {
            start["seq_ack"] = json!(self.sequence.map_or(-1, i32::from));
        } else {
            self.attempted_identify = true;
            start["user_id"] = json!(self.info.user);
            start["max_dave_protocol_version"] = json!(DAVE_VERSION);
        }
        wire::send(
            &mut connection.sender,
            Outgoing::Json(if resume { 7 } else { 0 }, start),
        )
        .await?;
        let mut state = RunState {
            deadline: Some(Instant::now() + NEGOTIATION_TIMEOUT),
            heartbeat: None,
            resume,
            connected: false,
            encryption_announced: resume && self.e2ee.audio_ready(),
        };
        let mut datagram = [0; MAX_DATAGRAM + 1];
        loop {
            let message = {
                // Soketto may have read a partial frame. Keep the read future
                // alive while servicing UDP, commands and heartbeat deadlines.
                let mut incoming = pin!(wire::receive(&mut connection.receiver));
                loop {
                    let now = Instant::now();
                    let (deadline, audio) = self.next_wake(&state, now);
                    let activity = if commands.stop.is_closed() {
                        Activity::Stop
                    } else if deadline <= now {
                        Activity::Tick(now)
                    } else {
                        let socket = self.media.as_ref().map(|media| &media.udp.socket);
                        match select(
                            incoming.as_mut(),
                            pin!(activity(deadline, audio, socket, commands, &mut datagram)),
                        )
                        .await
                        {
                            Either::Left((message, _)) => break message?,
                            Either::Right((activity, _)) => activity,
                        }
                    };
                    let should_close = match activity {
                        Activity::Stop => true,
                        Activity::Tick(now) => {
                            self.tick(now, &mut state, &mut connection.sender).await?;
                            false
                        }
                        Activity::Datagram(result) => {
                            let count = result.map_err(|_| VoiceError::Udp)?;
                            self.datagram(
                                &datagram[..count],
                                state.connected,
                                &mut connection.sender,
                                handle,
                            )
                            .await?
                            .is_break()
                        }
                        Activity::Audio(command) => {
                            self.audio(command, &mut connection.sender).await?;
                            false
                        }
                    };
                    if should_close {
                        return wire::close(&mut connection.sender).await;
                    }
                }
            };
            if let Some(sequence) = message.sequence() {
                self.sequence = Some(sequence);
            }
            let action = self
                .message(message, &mut state, &mut connection.sender, handle)
                .await?;
            if action.is_break() {
                return wire::close(&mut connection.sender).await;
            }
            if state.connected {
                let encrypted = self.e2ee.audio_ready();
                if encrypted
                    && !state.encryption_announced
                    && handle(VoiceEvent::EncryptionReady).is_break()
                {
                    return wire::close(&mut connection.sender).await;
                }
                state.encryption_announced = encrypted;
            }
        }
    }

    fn next_wake(&self, state: &RunState, now: Instant) -> (Instant, bool) {
        let mut deadline = state.deadline.unwrap_or(now + NEGOTIATION_TIMEOUT);
        if let Some(heartbeat) = state.heartbeat.as_ref() {
            deadline = deadline.min(heartbeat.due);
        }
        let mut audio = false;
        if let Some(media) = self.media.as_ref() {
            if let MediaPhase::Discovery { due, .. } = media.phase {
                deadline = deadline.min(due);
            }
            if state.connected && self.e2ee.audio_ready() {
                if media.silence_left > 0 || now < media.next_audio {
                    deadline = deadline.min(media.next_audio);
                } else {
                    audio = true;
                }
            }
            if state.connected {
                deadline = deadline.min(media.keepalive);
            }
        }
        (deadline, audio)
    }

    async fn tick<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        now: Instant,
        state: &mut RunState,
        sender: &mut WebSocketSender<S>,
    ) -> VoiceResult<()> {
        if state.deadline.is_some_and(|deadline| now >= deadline) {
            return Err(VoiceError::TimedOut);
        }
        if let Some(heartbeat) = state
            .heartbeat
            .as_mut()
            .filter(|heartbeat| now >= heartbeat.due)
        {
            if heartbeat.awaiting {
                return Err(VoiceError::HeartbeatTimeout);
            }
            heartbeat.nonce = heartbeat.nonce.wrapping_add(1);
            heartbeat.awaiting = true;
            heartbeat.due = now + heartbeat.interval;
            wire::send(
                sender,
                Outgoing::Json(
                    3,
                    json!({"t":heartbeat.nonce,
                "seq_ack":self.sequence.map_or(-1, i32::from)}),
                ),
            )
            .await?;
        }
        if let Some(media) = self.media.as_mut() {
            if let MediaPhase::Discovery { due, sent } = &mut media.phase {
                if now >= *due {
                    if *sent >= DISCOVERY_ATTEMPTS {
                        return Err(VoiceError::TimedOut);
                    }
                    media.udp.discover().await?;
                    *sent += 1;
                    *due = now + DISCOVERY_INTERVAL;
                }
            }
            if state.connected
                && self.e2ee.audio_ready()
                && media.silence_left > 0
                && now >= media.next_audio
            {
                Self::send_audio(&mut self.e2ee, media, &SILENCE, 960).await?;
                media.silence_left -= 1;
                if media.silence_left == 0 {
                    wire::send(
                        sender,
                        Outgoing::Json(5, json!({"ssrc":media.udp.ssrc,"speaking":0,"delay":0})),
                    )
                    .await?;
                    media.speaking = false;
                }
            }
            if state.connected && now >= media.keepalive {
                media.udp.send(&media.udp.ssrc.to_be_bytes()).await?;
                media.keepalive = now + UDP_KEEPALIVE;
            }
        }
        Ok(())
    }

    async fn message<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        message: IncomingMessage,
        state: &mut RunState,
        sender: &mut WebSocketSender<S>,
        handle: &mut impl FnMut(VoiceEvent) -> ControlFlow<()>,
    ) -> VoiceResult<ControlFlow<()>> {
        let (op, data) = match message {
            IncomingMessage::Json { op, data, .. } => (op, data),
            IncomingMessage::Binary { op, data, .. } => {
                for response in self.e2ee.binary(op, &data)? {
                    signalling(sender, response).await?;
                }
                return Ok(ControlFlow::Continue(()));
            }
        };
        match op {
            2 if !state.resume && self.media.is_none() => {
                self.begin_discovery(Udp::connect(decode(data)?).await?)
                    .await?;
            }
            4 if !state.resume => {
                let media = self
                    .media
                    .as_mut()
                    .filter(|media| matches!(media.phase, MediaPhase::SelectProtocol))
                    .ok_or(VoiceError::InvalidPayload)?;
                let description: SessionDescription = decode(data)?;
                if description.mode != media.udp.mode.name() {
                    return Err(VoiceError::UnsupportedEncryption);
                }
                let key = self.e2ee.initialize(description.dave_protocol_version)?;
                signalling(sender, key).await?;
                media.phase =
                    MediaPhase::Ready(Transport::new(media.udp.mode, description.secret_key)?);
                if state.heartbeat.is_some() {
                    return Ok(state.establish(
                        VoiceEvent::Ready {
                            ssrc: media.udp.ssrc,
                        },
                        handle,
                    ));
                }
            }
            5 => {
                #[derive(Deserialize)]
                struct Speaking {
                    user_id: UserId,
                    ssrc: u32,
                    speaking: u32,
                }
                let speaking: Speaking = decode(data)?;
                if speaking.ssrc == 0
                    || (!self.sources.contains_key(&speaking.ssrc)
                        && self.sources.len() >= MAX_SOURCES)
                {
                    return Err(VoiceError::InvalidPayload);
                }
                // A user can replace their transmitting SSRC after reconnecting.
                self.sources
                    .retain(|ssrc, user| *user != speaking.user_id || *ssrc == speaking.ssrc);
                self.sources.insert(speaking.ssrc, speaking.user_id);
                return Ok(handle(VoiceEvent::Speaking {
                    user_id: speaking.user_id,
                    ssrc: speaking.ssrc,
                    flags: speaking.speaking,
                }));
            }
            6 => {
                #[derive(Deserialize)]
                struct Ack {
                    t: u64,
                }
                let ack: Ack = decode(data)?;
                if let Some(heartbeat) = state
                    .heartbeat
                    .as_mut()
                    .filter(|heartbeat| heartbeat.nonce == ack.t)
                {
                    heartbeat.awaiting = false;
                }
            }
            8 if state.heartbeat.is_none() => {
                #[derive(Deserialize)]
                struct Hello {
                    v: Option<u8>,
                    heartbeat_interval: f64,
                }
                let hello: Hello = decode(data)?;
                if hello.v.is_some_and(|version| version != 8)
                    || !(1.0..=120_000.0).contains(&hello.heartbeat_interval)
                {
                    return Err(VoiceError::InvalidPayload);
                }
                let interval = Duration::from_secs_f64(hello.heartbeat_interval / 1000.0);
                let now = Instant::now();
                state.heartbeat = Some(Heartbeat {
                    interval,
                    due: now + interval,
                    nonce: 0,
                    awaiting: false,
                });
                if !state.resume
                    && let Some(media) = self
                        .media
                        .as_ref()
                        .filter(|media| matches!(media.phase, MediaPhase::Ready(_)))
                {
                    return Ok(state.establish(
                        VoiceEvent::Ready {
                            ssrc: media.udp.ssrc,
                        },
                        handle,
                    ));
                }
                if state.resume && state.connected {
                    state.deadline = None;
                }
            }
            9 if state.resume && !state.connected => {
                if let Some(media) = self.media.as_mut() {
                    media.speaking = false;
                    media.silence_left = 0;
                }
                return Ok(state.establish(VoiceEvent::Resumed, handle));
            }
            11 => {
                #[derive(Deserialize)]
                struct Clients {
                    user_ids: Vec<UserId>,
                }
                for user in decode::<Clients>(data)?.user_ids {
                    self.e2ee.add(user)?;
                }
            }
            13 => {
                #[derive(Deserialize)]
                struct Client {
                    user_id: UserId,
                }
                let user = decode::<Client>(data)?.user_id;
                if user == self.info.user {
                    return Err(VoiceError::FreshJoinRequired);
                }
                self.e2ee.remove(user);
                self.sources.retain(|_, source| *source != user);
                return Ok(handle(VoiceEvent::Disconnected(user)));
            }
            21 | 22 | 24 => {
                if let Some(response) = self.e2ee.json(op, data)? {
                    signalling(sender, response).await?;
                }
            }
            2 | 4 | 8 | 9 => return Err(VoiceError::InvalidPayload),
            _ => {}
        }
        Ok(ControlFlow::Continue(()))
    }

    async fn datagram<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        bytes: &[u8],
        connected: bool,
        sender: &mut WebSocketSender<S>,
        handle: &mut impl FnMut(VoiceEvent) -> ControlFlow<()>,
    ) -> VoiceResult<ControlFlow<()>> {
        let Some(media) = self.media.as_mut() else {
            return Ok(ControlFlow::Continue(()));
        };
        match &media.phase {
            MediaPhase::Discovery { .. } => {
                if let Some(address) = media.udp.discovered(bytes) {
                    media.phase = MediaPhase::SelectProtocol;
                    signalling(sender, Outgoing::Json(1, json!({"protocol":"udp","data":{
                        "address":address.ip(), "port":address.port(), "mode":media.udp.mode.name(),
                    }}))).await?;
                }
            }
            MediaPhase::Ready(transport) if connected => {
                let Some(packet) = transport.decode(bytes) else {
                    return Ok(ControlFlow::Continue(()));
                };
                let Some(user) = self.sources.get(&packet.ssrc).copied() else {
                    return Ok(ControlFlow::Continue(()));
                };
                if let Some(opus) = self.e2ee.decrypt(user, &packet.payload) {
                    return Ok(handle(VoiceEvent::Audio(OpusPacket {
                        user_id: user,
                        ssrc: packet.ssrc,
                        sequence: packet.sequence,
                        timestamp: packet.timestamp,
                        opus,
                    })));
                }
            }
            _ => {}
        }
        Ok(ControlFlow::Continue(()))
    }

    async fn audio<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        command: AudioCommand,
        sender: &mut WebSocketSender<S>,
    ) -> VoiceResult<()> {
        let Some(media) = self.media.as_mut() else {
            return Err(VoiceError::InvalidPayload);
        };
        match command {
            AudioCommand::Packet(opus, samples) => {
                if !media.speaking {
                    wire::send(
                        sender,
                        Outgoing::Json(5, json!({"ssrc":media.udp.ssrc,"speaking":1,"delay":0})),
                    )
                    .await?;
                    media.speaking = true;
                }
                Self::send_audio(&mut self.e2ee, media, &opus, samples).await
            }
            AudioCommand::FinishSpeaking => {
                if media.speaking {
                    media.silence_left = 5;
                }
                Ok(())
            }
        }
    }

    async fn send_audio(
        e2ee: &mut Encryption,
        media: &mut Media,
        opus: &[u8],
        samples: u16,
    ) -> VoiceResult<()> {
        let MediaPhase::Ready(transport) = &mut media.phase else {
            return Err(VoiceError::InvalidPayload);
        };
        let sealed = e2ee.encrypt(opus)?;
        let packet = transport.encode(media.udp.ssrc, samples, &sealed)?;
        media.udp.send(&packet).await?;
        let now = Instant::now();
        media.keepalive = now + UDP_KEEPALIVE;
        media.next_audio = now + Duration::from_nanos(u64::from(samples) * 1_000_000_000 / RATE);
        Ok(())
    }
}

impl RunState {
    fn establish(
        &mut self,
        event: VoiceEvent,
        handle: &mut impl FnMut(VoiceEvent) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        self.connected = true;
        if self.heartbeat.is_some() {
            self.deadline = None;
        }
        handle(event)
    }
}

#[derive(Deserialize)]
struct SessionDescription {
    mode: String,
    dave_protocol_version: u16,
    #[serde(deserialize_with = "secret_key")]
    secret_key: Zeroizing<[u8; 32]>,
}

fn secret_key<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Zeroizing<[u8; 32]>, D::Error> {
    <[u8; 32]>::deserialize(deserializer).map(Zeroizing::new)
}

pub(super) fn decode<T: DeserializeOwned>(value: Value) -> VoiceResult<T> {
    serde_json::from_value(value).map_err(|_| VoiceError::InvalidPayload)
}

async fn signalling<S: AsyncRead + AsyncWrite + Unpin>(
    sender: &mut WebSocketSender<S>,
    outgoing: Outgoing,
) -> VoiceResult<()> {
    // MLS transitions and protocol selection have side effects. An uncertain
    // write cannot safely be replayed across a Voice Gateway resume.
    wire::send(sender, outgoing)
        .await
        .map_err(|_| VoiceError::Signalling)
}

fn can_resume(error: VoiceError) -> bool {
    matches!(
        error,
        VoiceError::Closed(None | Some(1006 | 1011 | 1012 | 1013 | 4015))
            | VoiceError::Transport
            | VoiceError::TimedOut
            | VoiceError::HeartbeatTimeout
            | VoiceError::Gateway(
                GatewayError::ProxyHandshake | GatewayError::ProxyRejected { status: 500..=599 }
            )
    )
}

enum Activity {
    Stop,
    Tick(Instant),
    Datagram(std::io::Result<usize>),
    Audio(AudioCommand),
}

async fn activity(
    deadline: Instant,
    audio: bool,
    udp: Option<&async_net::UdpSocket>,
    commands: &VoiceAudioCommands,
    datagram: &mut [u8],
) -> Activity {
    let stop = async {
        let _ = commands.stop.recv().await;
        Activity::Stop
    };
    let udp = async {
        match udp {
            Some(udp) => Activity::Datagram(udp.recv(datagram).await),
            None => pending().await,
        }
    };
    let outgoing = async {
        if audio {
            commands
                .frames
                .recv()
                .await
                .map_or(Activity::Stop, Activity::Audio)
        } else {
            pending().await
        }
    };
    let media = async {
        match select(pin!(outgoing), pin!(udp)).await {
            Either::Left((result, _)) | Either::Right((result, _)) => result,
        }
    };
    let timed = async {
        match select(pin!(stop), Timer::at(deadline)).await {
            Either::Left((stop, _)) => stop,
            Either::Right((now, _)) => Activity::Tick(now),
        }
    };
    match select(pin!(timed), pin!(media)).await {
        Either::Left((result, _)) | Either::Right((result, _)) => result,
    }
}
