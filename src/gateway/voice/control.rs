use async_channel::{Receiver, Sender, TrySendError, bounded};
use serde::Deserialize;
use serde_json::{Value, json};
use ureq::http::uri::Authority;
use zeroize::Zeroizing;

use super::{VoiceError, VoiceResult};
use crate::{
    ChannelId, GuildId, UserId,
    gateway::{Dispatch, Shard},
};

const STATE_QUEUE: usize = 16;

/// A bounded sender for voice state changes on the main Gateway.
#[derive(Clone)]
pub struct VoiceControl {
    shard: Shard,
    sender: Sender<StateUpdate>,
}

/// The receiving half of a voice-control pair, consumed by one Gateway run.
pub struct VoiceCommands {
    pub(in crate::gateway) shard: Shard,
    pub(in crate::gateway) receiver: Receiver<StateUpdate>,
}

pub(in crate::gateway) fn commands(shard: Shard) -> (VoiceControl, VoiceCommands) {
    let (sender, receiver) = bounded(STATE_QUEUE);
    (
        VoiceControl { shard, sender },
        VoiceCommands { shard, receiver },
    )
}

impl VoiceControl {
    /// Queues a join or move on the main Gateway. Wait for the matching events
    /// before starting the separate Voice Gateway session.
    pub fn join(
        &self,
        guild: GuildId,
        channel: ChannelId,
        self_mute: bool,
        self_deaf: bool,
    ) -> VoiceResult<()> {
        self.send(guild, Some(channel), self_mute, self_deaf)
    }

    /// Queues a disconnect from the guild's voice channel.
    pub fn leave(&self, guild: GuildId) -> VoiceResult<()> {
        self.send(guild, None, false, false)
    }

    fn send(
        &self,
        guild: GuildId,
        channel: Option<ChannelId>,
        mute: bool,
        deaf: bool,
    ) -> VoiceResult<()> {
        if !self.shard.contains_guild(guild) {
            return Err(VoiceError::WrongShard);
        }
        self.sender
            .try_send(StateUpdate {
                guild,
                channel,
                mute,
                deaf,
            })
            .map_err(queue_error)
    }
}

pub(super) fn queue_error<T>(error: TrySendError<T>) -> VoiceError {
    match error {
        TrySendError::Full(_) => VoiceError::QueueFull,
        TrySendError::Closed(_) => VoiceError::QueueClosed,
    }
}

pub(in crate::gateway) struct StateUpdate {
    guild: GuildId,
    channel: Option<ChannelId>,
    mute: bool,
    deaf: bool,
}

impl StateUpdate {
    pub(in crate::gateway) fn payload(self) -> Value {
        json!({"op":4,"d":{
            "guild_id": self.guild,
            "channel_id": self.channel,
            "self_mute": self.mute,
            "self_deaf": self.deaf,
        }})
    }
}

/// The public fields of a main Gateway voice state dispatch.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct VoiceState {
    pub guild_id: Option<GuildId>,
    pub channel_id: Option<ChannelId>,
    pub user_id: UserId,
    #[serde(default)]
    pub self_mute: bool,
    #[serde(default)]
    pub self_deaf: bool,
}

#[derive(Deserialize)]
struct StateDispatch {
    #[serde(flatten)]
    state: VoiceState,
    session_id: String,
}

#[derive(Deserialize)]
struct ServerDispatch {
    guild_id: GuildId,
    endpoint: Option<String>,
    token: String,
}

impl Dispatch {
    /// Reads the public, typed fields of a `VOICE_STATE_UPDATE` dispatch.
    pub fn voice_state(&self) -> VoiceResult<Option<VoiceState>> {
        match self.name.as_str() {
            "VOICE_STATE_UPDATE" => VoiceState::deserialize(&self.data)
                .map(Some)
                .map_err(|_| VoiceError::InvalidPayload),
            _ => Ok(None),
        }
    }

    /// Reads the bot account that owns a main Gateway READY session.
    pub fn ready_user_id(&self) -> VoiceResult<Option<UserId>> {
        if self.name != "READY" {
            return Ok(None);
        }
        #[derive(Deserialize)]
        struct ReadyUser {
            id: UserId,
        }
        ReadyUser::deserialize(&self.data["user"])
            .map(|user| Some(user.id))
            .map_err(|_| VoiceError::InvalidPayload)
    }
}

/// Collects the two main Gateway dispatches for one guild join request.
/// Create a fresh collector immediately before queuing a join or move and
/// feed it events in Gateway order. Use one outstanding join per guild.
pub struct VoiceJoin {
    guild: GuildId,
    channel: ChannelId,
    user: UserId,
    since: Option<u64>,
    state: Option<Zeroizing<String>>,
    server: Option<(VoiceEndpoint, Zeroizing<String>)>,
    finished: bool,
}

impl VoiceJoin {
    /// `since` is the last dispatched main Gateway sequence before the request.
    pub fn new(guild: GuildId, channel: ChannelId, user: UserId, since: Option<u64>) -> Self {
        Self {
            guild,
            channel,
            user,
            since,
            state: None,
            server: None,
            finished: false,
        }
    }

    /// Accepts either dispatch order and yields credentials once. A server
    /// update with a null endpoint invalidates any previously collected server.
    pub fn observe(&mut self, event: &Dispatch) -> VoiceResult<Option<VoiceConnectionInfo>> {
        if self.finished
            || self
                .since
                .is_some_and(|sequence| event.sequence <= sequence)
        {
            return Ok(None);
        }
        match event.name.as_str() {
            "VOICE_STATE_UPDATE" => {
                let state = StateDispatch::deserialize(&event.data)
                    .map_err(|_| VoiceError::InvalidPayload)?;
                if state.state.user_id != self.user || state.state.guild_id != Some(self.guild) {
                    return Ok(None);
                }
                if state.state.channel_id != Some(self.channel) {
                    self.state = None;
                    self.server = None;
                    return Ok(None);
                }
                self.state = Some(credential(state.session_id)?);
            }
            "VOICE_SERVER_UPDATE" => {
                let server = ServerDispatch::deserialize(&event.data)
                    .map_err(|_| VoiceError::InvalidPayload)?;
                if server.guild_id != self.guild {
                    return Ok(None);
                }
                self.server = server
                    .endpoint
                    .map(|endpoint| {
                        Ok((VoiceEndpoint::parse(&endpoint)?, credential(server.token)?))
                    })
                    .transpose()?;
            }
            _ => return Ok(None),
        }
        let Some((endpoint, token)) = self.server.take_if(|_| self.state.is_some()) else {
            return Ok(None);
        };
        let Some(session_id) = self.state.take() else {
            return Ok(None);
        };
        self.finished = true;
        Ok(Some(VoiceConnectionInfo {
            guild: self.guild,
            channel: self.channel,
            user: self.user,
            session_id,
            endpoint,
            token,
        }))
    }
}

fn credential(value: String) -> VoiceResult<Zeroizing<String>> {
    let value = Zeroizing::new(value);
    if value.is_empty() || value.len() > 4096 || !value.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(VoiceError::InvalidPayload);
    }
    Ok(value)
}

/// Ephemeral voice credentials collected for one bot, guild, and channel.
/// Obtain a fresh value after a move or an invalid voice session.
pub struct VoiceConnectionInfo {
    pub(super) guild: GuildId,
    pub(super) channel: ChannelId,
    pub(super) user: UserId,
    pub(super) session_id: Zeroizing<String>,
    pub(super) endpoint: VoiceEndpoint,
    pub(super) token: Zeroizing<String>,
}

impl std::fmt::Debug for VoiceConnectionInfo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VoiceConnectionInfo")
            .field("guild", &self.guild)
            .field("channel", &self.channel)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

pub(super) struct VoiceEndpoint {
    pub(super) host: String,
    pub(super) port: u16,
}

impl VoiceEndpoint {
    fn parse(value: &str) -> VoiceResult<Self> {
        if value.len() > 260 || value.contains(['/', '?', '#', '@']) {
            return Err(VoiceError::InvalidEndpoint);
        }
        let authority: Authority = value.parse().map_err(|_| VoiceError::InvalidEndpoint)?;
        let host = authority.host().to_ascii_lowercase();
        if host.len() > 253 {
            return Err(VoiceError::InvalidEndpoint);
        }
        let prefix = host
            .strip_suffix(".discord.media")
            .ok_or(VoiceError::InvalidEndpoint)?;
        if prefix.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        }) {
            return Err(VoiceError::InvalidEndpoint);
        }
        let port = match authority.port_u16() {
            Some(port) if port != 0 => port,
            None if authority.as_str() == authority.host() => 443,
            _ => return Err(VoiceError::InvalidEndpoint),
        };
        Ok(Self { host, port })
    }
}
