//! Discord Gateway v10 sessions over secure WebSockets.

mod admission;
mod compression;
mod events;
mod socket;
#[cfg(feature = "voice")]
pub mod voice;
pub(crate) use admission::IdentifyAdmission;
pub use admission::Shard;
pub use compression::GatewayCompression;
pub use events::{
    DispatchData, GuildMemberEvent, GuildMemberRemoveEvent, GuildRoleDeleteEvent, GuildRoleEvent,
    MessageDeleteEvent,
};
#[cfg(test)]
mod tests;

use std::{
    fmt,
    ops::ControlFlow,
    pin::pin,
    time::{Duration, Instant},
};

use async_io::Timer;
use futures_util::{
    future::{Either, select},
    io::{AsyncRead, AsyncWrite},
};
use serde::Deserialize;
use serde_json::{Value, json};
use soketto::connection::Sender;

use crate::{
    ApplicationId,
    rest::{Message, RestClient, RestError},
};
use socket::{Connection, GatewayHost, before};

const HELLO_TIMEOUT: Duration = Duration::from_secs(15);
const SESSION_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HEARTBEAT_MS: u64 = 120_000;

/// Gateway intent bits. Use only the bits needed by the application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Intents(u64);

impl Intents {
    pub const NONE: Self = Self(0);
    pub const GUILDS: Self = Self(1 << 0);
    pub const GUILD_MEMBERS: Self = Self(1 << 1);
    pub const GUILD_VOICE_STATES: Self = Self(1 << 7);
    pub const GUILD_PRESENCES: Self = Self(1 << 8);
    pub const GUILD_MESSAGES: Self = Self(1 << 9);
    pub const DIRECT_MESSAGES: Self = Self(1 << 12);
    pub const MESSAGE_CONTENT: Self = Self(1 << 15);

    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// A Discord dispatch. Data may contain private fields, including interaction tokens.
pub struct Dispatch {
    pub name: String,
    pub sequence: u64,
    pub data: Value,
}

impl Dispatch {
    /// Decodes a MESSAGE_CREATE dispatch using Discord's message object.
    pub fn message_create(&self) -> Result<Option<Message>, GatewayError> {
        if self.name != "MESSAGE_CREATE" {
            return Ok(None);
        }
        self.decode().map(Some)
    }

    fn decode<'a, T: Deserialize<'a>>(&'a self) -> Result<T, GatewayError> {
        T::deserialize(&self.data).map_err(|_| GatewayError::InvalidPayload)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Recovery {
    Resume,
    Identify,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GatewayError {
    #[cfg(feature = "voice")]
    VoiceIntentRequired,
    Rest(RestError),
    InvalidUrl,
    InvalidDiscovery,
    ShardingRequired {
        recommended_shards: u32,
    },
    SessionStartLimited {
        retry_after: Duration,
    },
    IdentifyRequired,
    InvalidShard,
    ShardCountConflict,
    ShardMismatch,
    InvalidResumePolicy,
    IdentifyRateLimited {
        retry_after: Duration,
    },
    IdentifyStateUnavailable,
    Handshake,
    TimedOut,
    Transport,
    ProxyConfiguration,
    ProxyHandshake,
    ProxyRejected {
        status: u16,
    },
    InvalidPayload,
    CompressionUnavailable,
    IdentityMismatch,
    Randomness,
    HeartbeatTimeout,
    Reconnect {
        recovery: Recovery,
    },
    Closed {
        code: Option<u16>,
        recovery: Recovery,
    },
}

impl fmt::Display for GatewayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(feature = "voice")]
            Self::VoiceIntentRequired => {
                f.write_str("voice control requires the guild voice states intent")
            }
            Self::Rest(error) => write!(f, "Gateway discovery failed: {error}"),
            Self::InvalidUrl => f.write_str("unexpected Discord Gateway URL"),
            Self::InvalidDiscovery => f.write_str("invalid Discord Gateway discovery response"),
            Self::ShardingRequired { recommended_shards } => {
                write!(f, "Discord recommends {recommended_shards} Gateway shards")
            }
            Self::SessionStartLimited { retry_after } => {
                write!(
                    f,
                    "Discord Gateway session start limit, retry after {retry_after:?}"
                )
            }
            Self::IdentifyRequired => f.write_str("new Gateway discovery is required"),
            Self::InvalidShard => f.write_str("invalid Discord Gateway shard index or count"),
            Self::ShardCountConflict => f.write_str(
                "Gateway clients sharing this REST client must use the same shard count",
            ),
            Self::ShardMismatch => {
                f.write_str("Discord Gateway READY belongs to a different shard")
            }
            Self::InvalidResumePolicy => f.write_str("invalid Discord Gateway Resume retry policy"),
            Self::IdentifyRateLimited { retry_after } => write!(
                f,
                "Gateway Identify bucket is cooling down for {retry_after:?}"
            ),
            Self::IdentifyStateUnavailable => f.write_str("Gateway Identify state is unavailable"),
            Self::Handshake => f.write_str("Discord Gateway WebSocket handshake failed"),
            Self::TimedOut => f.write_str("Discord Gateway operation timed out"),
            Self::Transport => f.write_str("Discord Gateway transport failed"),
            Self::ProxyConfiguration => {
                f.write_str("Discord Gateway requires a valid HTTP CONNECT proxy configuration")
            }
            Self::ProxyHandshake => f.write_str("Discord Gateway HTTP CONNECT handshake failed"),
            Self::ProxyRejected { status } => write!(
                f,
                "Discord Gateway HTTP CONNECT proxy returned HTTP {status}"
            ),
            Self::InvalidPayload => f.write_str("invalid Discord Gateway payload"),
            Self::CompressionUnavailable => {
                f.write_str("could not initialize Discord Gateway decompression")
            }
            Self::IdentityMismatch => {
                f.write_str("Discord Gateway authenticated another application")
            }
            Self::Randomness => {
                f.write_str("could not obtain randomness for Gateway heartbeat scheduling")
            }
            Self::HeartbeatTimeout => {
                f.write_str("Discord Gateway did not acknowledge its heartbeat")
            }
            Self::Reconnect { recovery } => {
                write!(f, "Discord Gateway requested reconnect ({recovery:?})")
            }
            Self::Closed { code, recovery } => write!(
                f,
                "Discord Gateway connection closed ({code:?}, {recovery:?})"
            ),
        }
    }
}

impl std::error::Error for GatewayError {}

impl From<RestError> for GatewayError {
    fn from(error: RestError) -> Self {
        Self::Rest(error)
    }
}

/// Limits how many Resume attempts a Gateway run can make after disconnects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumePolicy {
    retries: u8,
    initial_delay: Duration,
    max_delay: Duration,
}

impl ResumePolicy {
    pub fn new(
        retries: u8,
        initial_delay: Duration,
        max_delay: Duration,
    ) -> Result<Self, GatewayError> {
        if retries == 0
            || initial_delay.is_zero()
            || initial_delay > max_delay
            || Instant::now().checked_add(max_delay).is_none()
        {
            return Err(GatewayError::InvalidResumePolicy);
        }
        Ok(Self {
            retries,
            initial_delay,
            max_delay,
        })
    }

    fn delays(self) -> impl Iterator<Item = Duration> {
        std::iter::successors(Some(self.initial_delay), move |delay| {
            Some(delay.saturating_mul(2).min(self.max_delay))
        })
        .take(usize::from(self.retries))
    }
}

impl Default for ResumePolicy {
    fn default() -> Self {
        Self {
            retries: 3,
            initial_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(8),
        }
    }
}

/// Application-bound Gateway client. The caller drives the session future.
pub struct Gateway<'a> {
    rest: &'a RestClient,
    intents: Intents,
    shard: Shard,
    compression: GatewayCompression,
    initial_host: Option<GatewayHost>,
    session: Option<Session>,
}

impl<'a> Gateway<'a> {
    /// Performs blocking REST discovery, verifies the token's application,
    /// and checks Discord's suggested shard count and session-start budget.
    pub fn discover(rest: &'a RestClient, intents: Intents) -> Result<Self, GatewayError> {
        Self::discover_shard(rest, intents, Shard::single())
    }

    /// Performs discovery for one shard. All shards of the application should
    /// share the same REST client to coordinate Identify buckets and quota.
    pub fn discover_shard(
        rest: &'a RestClient,
        intents: Intents,
        shard: Shard,
    ) -> Result<Self, GatewayError> {
        Self::discover_with_compression(rest, intents, shard, GatewayCompression::None)
    }

    /// Selects a transport encoding for the new session and its future Resume attempts.
    pub fn discover_with_compression(
        rest: &'a RestClient,
        intents: Intents,
        shard: Shard,
        compression: GatewayCompression,
    ) -> Result<Self, GatewayError> {
        rest.current_application()?;
        let discovery_started = Instant::now();
        let info = rest.gateway_bot()?;
        let limit = info.session_start_limit;
        if info.shards == 0
            || limit.total == 0
            || limit.remaining > limit.total
            || limit.max_concurrency == 0
        {
            return Err(GatewayError::InvalidDiscovery);
        }
        if info.shards > shard.total() {
            return Err(GatewayError::ShardingRequired {
                recommended_shards: info.shards,
            });
        }
        let host = GatewayHost::parse(&info.url)?;
        rest.identify_admission
            .lock()
            .map_err(|_| GatewayError::IdentifyStateUnavailable)?
            .observe(shard, &limit, discovery_started, Instant::now())?;
        if limit.remaining == 0 {
            return Err(GatewayError::SessionStartLimited {
                retry_after: Duration::from_millis(limit.reset_after),
            });
        }
        Ok(Self {
            rest,
            intents,
            shard,
            compression,
            initial_host: Some(host),
            session: None,
        })
    }

    pub const fn shard(&self) -> Shard {
        self.shard
    }

    pub const fn can_resume(&self) -> bool {
        self.session.is_some()
    }

    /// On the first call, identifies with the discovered host. Later calls
    /// resume an eligible session with the last delivered sequence.
    ///
    /// Return [ControlFlow::Break] from the handler to close the session cleanly.
    /// Keep handlers short to allow the future to service heartbeat deadlines.
    /// Callers own reconnect backoff. Call [Self::discover] again before a
    /// fresh Identify when Discord invalidates a session.
    pub async fn run(
        &mut self,
        mut handle: impl FnMut(Dispatch) -> ControlFlow<()>,
    ) -> Result<(), GatewayError> {
        self.run_inner(
            &mut handle,
            #[cfg(feature = "voice")]
            None,
        )
        .await
    }

    /// Creates a bounded channel for voice state changes on this Gateway shard.
    #[cfg(feature = "voice")]
    pub fn voice_control(&self) -> (voice::VoiceControl, voice::VoiceCommands) {
        voice::commands(self.shard)
    }

    /// Runs the main Gateway with a voice command receiver. A reconnect needs
    /// a new receiver, so queued voice state changes cannot cross sessions.
    #[cfg(feature = "voice")]
    pub async fn run_with_voice(
        &mut self,
        commands: voice::VoiceCommands,
        mut handle: impl FnMut(Dispatch) -> ControlFlow<()>,
    ) -> Result<(), GatewayError> {
        if self.intents.0 & Intents::GUILD_VOICE_STATES.0 == 0 {
            return Err(GatewayError::VoiceIntentRequired);
        }
        if commands.shard != self.shard {
            return Err(GatewayError::ShardMismatch);
        }
        self.run_inner(&mut handle, Some(&commands)).await
    }

    async fn run_inner(
        &mut self,
        handle: &mut impl FnMut(Dispatch) -> ControlFlow<()>,
        #[cfg(feature = "voice")] commands: Option<&voice::VoiceCommands>,
    ) -> Result<(), GatewayError> {
        let (host, start) = self.start()?;
        let result = async {
            let mut connection = Connection::connect(&host, self.compression).await?;
            self.drive(
                &mut connection,
                start,
                handle,
                #[cfg(feature = "voice")]
                commands,
            )
            .await
        }
        .await;
        self.finish(result)
    }

    /// Runs the session and applies bounded backoff to recoverable disconnects.
    /// Discord requiring a fresh Identify is returned to the caller for
    /// rediscovery. Dropping the future stops further connection attempts.
    pub async fn run_with_resume(
        &mut self,
        policy: ResumePolicy,
        mut handle: impl FnMut(Dispatch) -> ControlFlow<()>,
    ) -> Result<(), GatewayError> {
        let mut delays = policy.delays();
        loop {
            let result = self.run(&mut handle).await;
            if !self.can_resume() || !matches!(result, Err(error) if can_retry_resume(error)) {
                return result;
            }
            let Some(delay) = delays.next() else {
                return result;
            };
            let deadline = Instant::now()
                .checked_add(delay)
                .ok_or(GatewayError::InvalidResumePolicy)?;
            Timer::at(deadline).await;
        }
    }

    fn start(&self) -> Result<(GatewayHost, Value), GatewayError> {
        let token = self.rest.gateway_token()?;
        let (host, start) = match self.session.as_ref() {
            Some(session) => (
                session.host.clone(),
                json!({"op": 6, "d": {
                    "token": token,
                    "session_id": session.id,
                    "seq": session.sequence
                }}),
            ),
            None => (
                self.initial_host
                    .clone()
                    .ok_or(GatewayError::IdentifyRequired)?,
                json!({"op": 2, "d": {
                    "token": token,
                    "intents": self.intents.0,
                    "shard": self.shard.wire(),
                    "properties": {"os": std::env::consts::OS, "browser": "talos", "device": "talos"}
                }}),
            ),
        };
        Ok((host, start))
    }

    fn finish(&mut self, result: Result<(), GatewayError>) -> Result<(), GatewayError> {
        match result {
            Ok(()) => self.session = None,
            Err(GatewayError::Reconnect { recovery } | GatewayError::Closed { recovery, .. })
                if recovery != Recovery::Resume =>
            {
                self.session = None;
            }
            Err(
                GatewayError::IdentityMismatch
                | GatewayError::InvalidPayload
                | GatewayError::InvalidUrl
                | GatewayError::ShardMismatch,
            ) => {
                self.session = None;
            }
            _ => {}
        }
        result
    }

    async fn drive<T: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        connection: &mut Connection<T>,
        start: Value,
        handle: &mut impl FnMut(Dispatch) -> ControlFlow<()>,
        #[cfg(feature = "voice")] mut commands: Option<&voice::VoiceCommands>,
    ) -> Result<(), GatewayError> {
        let mut decoder = compression::Decoder::new(self.compression)?;
        let hello = before(
            Instant::now() + HELLO_TIMEOUT,
            socket::receive(&mut connection.receiver, &mut decoder),
        )
        .await??;
        if hello.op != 10 {
            return Err(GatewayError::InvalidPayload);
        }
        let hello: Hello =
            serde_json::from_value(hello.data).map_err(|_| GatewayError::InvalidPayload)?;
        let mut heartbeat = Heartbeat::new(hello.heartbeat_interval)?;
        let write_deadline = Instant::now() + WRITE_TIMEOUT;
        if self.session.is_none() {
            let reservation = self
                .rest
                .identify_admission
                .lock()
                .map_err(|_| GatewayError::IdentifyStateUnavailable)?
                .reserve(self.shard, Instant::now())?;
            self.initial_host = None;
            let result = socket::send(&mut connection.sender, start, write_deadline).await;
            self.rest
                .identify_admission
                .lock()
                .map_err(|_| GatewayError::IdentifyStateUnavailable)?
                .finish_write(reservation, Instant::now());
            result?;
        } else {
            socket::send(&mut connection.sender, start, write_deadline).await?;
        }
        let mut session_deadline = Some(Instant::now() + SESSION_TIMEOUT);
        loop {
            let frame = {
                let mut receive = pin!(socket::receive(&mut connection.receiver, &mut decoder));
                loop {
                    let heartbeat_deadline = heartbeat.deadline();
                    let wake = session_deadline.map_or(heartbeat_deadline, |deadline| {
                        deadline.min(heartbeat_deadline)
                    });
                    let timer = Timer::at(wake);
                    #[cfg(feature = "voice")]
                    let timer = pin!(async move {
                        if let Some(commands) = commands.filter(|_| session_deadline.is_none()) {
                            match select(timer, pin!(commands.receiver.recv())).await {
                                Either::Left((now, _)) => Ok(now),
                                Either::Right((request, _)) => Err(request),
                            }
                        } else {
                            Ok(timer.await)
                        }
                    });
                    match select(timer, receive.as_mut()).await {
                        Either::Right((frame, _)) => break frame?,
                        Either::Left((now, _)) => {
                            #[cfg(feature = "voice")]
                            let now = match now {
                                Ok(now) => now,
                                Err(Ok(request)) => {
                                    socket::send(
                                        &mut connection.sender,
                                        request.payload(),
                                        Instant::now() + WRITE_TIMEOUT,
                                    )
                                    .await?;
                                    continue;
                                }
                                Err(Err(_)) => {
                                    commands = None;
                                    continue;
                                }
                            };
                            if session_deadline.is_some_and(|deadline| deadline <= now) {
                                return Err(GatewayError::TimedOut);
                            }
                            heartbeat.schedule(now)?;
                            self.send_heartbeat(&mut connection.sender, &mut heartbeat)
                                .await?;
                        }
                    }
                }
            };
            match frame.op {
                0 => {
                    let event = self.track_dispatch(frame, &mut session_deadline)?;
                    if handle(event).is_break() {
                        self.session = None;
                        return socket::close(
                            &mut connection.sender,
                            Instant::now() + WRITE_TIMEOUT,
                        )
                        .await;
                    }
                }
                1 => {
                    self.send_heartbeat(&mut connection.sender, &mut heartbeat)
                        .await?
                }
                7 => return Err(self.reconnect(true)),
                9 => {
                    return Err(
                        self.reconnect(frame.data.as_bool().ok_or(GatewayError::InvalidPayload)?)
                    );
                }
                10 => return Err(GatewayError::InvalidPayload),
                11 => heartbeat.ack_deadline = None,
                _ => {}
            }
        }
    }

    async fn send_heartbeat<T: AsyncRead + AsyncWrite + Unpin>(
        &self,
        sender: &mut Sender<T>,
        heartbeat: &mut Heartbeat,
    ) -> Result<(), GatewayError> {
        let sequence = self.session.as_ref().map(|session| session.sequence);
        socket::send(
            sender,
            json!({"op": 1, "d": sequence}),
            Instant::now() + WRITE_TIMEOUT,
        )
        .await?;
        heartbeat
            .ack_deadline
            .get_or_insert_with(|| Instant::now() + heartbeat.interval);
        Ok(())
    }

    fn reconnect(&self, resume_allowed: bool) -> GatewayError {
        GatewayError::Reconnect {
            recovery: if resume_allowed && self.can_resume() {
                Recovery::Resume
            } else {
                Recovery::Identify
            },
        }
    }

    fn track_dispatch(
        &mut self,
        frame: Frame,
        session_deadline: &mut Option<Instant>,
    ) -> Result<Dispatch, GatewayError> {
        let name = frame.name.ok_or(GatewayError::InvalidPayload)?;
        let sequence = frame.sequence.ok_or(GatewayError::InvalidPayload)?;
        match (name.as_str(), self.session.as_mut()) {
            ("READY", None) => {
                let ready =
                    Ready::deserialize(&frame.data).map_err(|_| GatewayError::InvalidPayload)?;
                if ready.application.id != self.rest.application_id() {
                    return Err(GatewayError::IdentityMismatch);
                }
                if ready.shard.is_some_and(|shard| shard != self.shard.wire())
                    || (self.shard.total() > 1 && ready.shard.is_none())
                {
                    return Err(GatewayError::ShardMismatch);
                }
                if ready.session_id.is_empty() || ready.session_id.len() > 256 {
                    return Err(GatewayError::InvalidPayload);
                }
                self.session = Some(Session {
                    sequence,
                    host: GatewayHost::parse(ready.resume_gateway_url)?,
                    id: ready.session_id.into(),
                });
                *session_deadline = None;
            }
            ("READY", Some(_)) | (_, None) => return Err(GatewayError::InvalidPayload),
            (_, Some(session)) if sequence <= session.sequence => {
                return Err(GatewayError::InvalidPayload);
            }
            ("RESUMED", Some(session)) => {
                if session_deadline.take().is_none() {
                    return Err(GatewayError::InvalidPayload);
                }
                session.sequence = sequence;
            }
            (_, Some(session)) => session.sequence = sequence,
        }
        let mut data = frame.data;
        if name == "READY" {
            if let Some(ready) = data.as_object_mut() {
                ready.remove("session_id");
            }
        }
        Ok(Dispatch {
            name,
            sequence,
            data,
        })
    }
}

fn can_retry_resume(error: GatewayError) -> bool {
    matches!(
        error,
        GatewayError::Transport
            | GatewayError::TimedOut
            | GatewayError::HeartbeatTimeout
            | GatewayError::ProxyHandshake
            | GatewayError::ProxyRejected { status: 500..=599 }
            | GatewayError::Reconnect {
                recovery: Recovery::Resume
            }
            | GatewayError::Closed {
                recovery: Recovery::Resume,
                ..
            }
    )
}

#[derive(Deserialize)]
struct Frame {
    op: u8,
    #[serde(rename = "t")]
    name: Option<String>,
    #[serde(rename = "s")]
    sequence: Option<u64>,
    #[serde(rename = "d", default)]
    data: Value,
}

#[derive(Deserialize)]
struct Hello {
    heartbeat_interval: u64,
}

#[derive(Deserialize)]
struct Ready<'a> {
    session_id: &'a str,
    resume_gateway_url: &'a str,
    application: ReadyApplication,
    shard: Option<[u32; 2]>,
}

#[derive(Deserialize)]
struct ReadyApplication {
    id: ApplicationId,
}

struct Session {
    sequence: u64,
    host: GatewayHost,
    id: String,
}

struct Heartbeat {
    interval: Duration,
    due: Instant,
    ack_deadline: Option<Instant>,
}

impl Heartbeat {
    fn new(milliseconds: u64) -> Result<Self, GatewayError> {
        if !(1..=MAX_HEARTBEAT_MS).contains(&milliseconds) {
            return Err(GatewayError::InvalidPayload);
        }
        let mut jitter = [0; 8];
        getrandom::fill(&mut jitter).map_err(|_| GatewayError::Randomness)?;
        let delay = Duration::from_millis(u64::from_ne_bytes(jitter) % milliseconds);
        Ok(Self {
            interval: Duration::from_millis(milliseconds),
            due: Instant::now() + delay,
            ack_deadline: None,
        })
    }

    fn deadline(&self) -> Instant {
        self.ack_deadline
            .map_or(self.due, |deadline| deadline.min(self.due))
    }

    fn schedule(&mut self, now: Instant) -> Result<(), GatewayError> {
        if self.ack_deadline.is_some_and(|deadline| deadline <= now) {
            return Err(GatewayError::HeartbeatTimeout);
        }
        self.due = now + self.interval;
        Ok(())
    }
}
