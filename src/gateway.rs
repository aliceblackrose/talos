//! Optional single-shard Discord Gateway v10 session over a secure WebSocket.

mod socket;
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
        Message::deserialize(&self.data)
            .map(Some)
            .map_err(|_| GatewayError::InvalidPayload)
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
    Handshake,
    TimedOut,
    Transport,
    ProxyConfiguration,
    ProxyHandshake,
    ProxyRejected {
        status: u16,
    },
    InvalidPayload,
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

/// Application-bound Gateway client. The caller drives the session future.
pub struct Gateway<'a> {
    rest: &'a RestClient,
    intents: Intents,
    initial_host: Option<GatewayHost>,
    session: Option<Session>,
}

impl<'a> Gateway<'a> {
    /// Performs blocking REST discovery, verifies the token's application,
    /// and checks Discord's suggested shard count and session-start budget.
    pub fn discover(rest: &'a RestClient, intents: Intents) -> Result<Self, GatewayError> {
        rest.current_application()?;
        let info = rest.gateway_bot()?;
        let limit = info.session_start_limit;
        if info.shards == 0
            || limit.total == 0
            || limit.remaining > limit.total
            || limit.max_concurrency == 0
        {
            return Err(GatewayError::InvalidDiscovery);
        }
        if info.shards > 1 {
            return Err(GatewayError::ShardingRequired {
                recommended_shards: info.shards,
            });
        }
        if limit.remaining == 0 {
            return Err(GatewayError::SessionStartLimited {
                retry_after: Duration::from_millis(limit.reset_after),
            });
        }
        Ok(Self {
            rest,
            intents,
            initial_host: Some(GatewayHost::parse(&info.url)?),
            session: None,
        })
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
        let (host, start) = self.start()?;
        let result = async {
            let mut connection = Connection::connect(&host).await?;
            self.drive(&mut connection, start, &mut handle).await
        }
        .await;
        self.finish(result)
    }

    fn start(&mut self) -> Result<(GatewayHost, Value), GatewayError> {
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
                    .take()
                    .ok_or(GatewayError::IdentifyRequired)?,
                json!({"op": 2, "d": {
                    "token": token,
                    "intents": self.intents.0,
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
                | GatewayError::InvalidUrl,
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
    ) -> Result<(), GatewayError> {
        let mut buffer = Vec::new();
        let hello = before(
            Instant::now() + HELLO_TIMEOUT,
            socket::receive(&mut connection.receiver, &mut buffer),
        )
        .await??;
        if hello.op != 10 {
            return Err(GatewayError::InvalidPayload);
        }
        let hello: Hello =
            serde_json::from_value(hello.data).map_err(|_| GatewayError::InvalidPayload)?;
        let mut heartbeat = Heartbeat::new(hello.heartbeat_interval)?;
        let write_deadline = Instant::now() + WRITE_TIMEOUT;
        socket::send(&mut connection.sender, start, write_deadline).await?;
        let mut session_deadline = Some(Instant::now() + SESSION_TIMEOUT);
        loop {
            let frame = {
                let mut receive = pin!(socket::receive(&mut connection.receiver, &mut buffer));
                loop {
                    let heartbeat_deadline = heartbeat.deadline();
                    let wake = session_deadline.map_or(heartbeat_deadline, |deadline| {
                        deadline.min(heartbeat_deadline)
                    });
                    let timer = Timer::at(wake);
                    match select(timer, receive.as_mut()).await {
                        Either::Right((frame, _)) => break frame?,
                        Either::Left((now, _)) => {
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
