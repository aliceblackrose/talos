//! Bot-authenticated Discord REST v10 and per-client rate-limit coordination.

mod attachments;
mod commands;
mod guilds;
mod messages;
mod rate_limits;
#[cfg(feature = "interaction-webhooks")]
mod webhooks;
#[cfg(feature = "interaction-webhooks")]
pub use webhooks::{InteractionResponseSession, InteractionWebhooks, WebhookError};
#[cfg(test)]
mod tests;

use std::{
    fmt,
    sync::{Mutex, TryLockError},
    time::{Duration, Instant},
};

use serde::{Deserialize, de::DeserializeOwned};
use ureq::{
    Agent,
    http::{HeaderValue, Method, Request, Response, header},
    tls::{RootCerts, TlsConfig, TlsProvider},
};

use crate::{
    API_VERSION, Application, ApplicationId, BotToken, ChannelId, GuildId, MessageId, UserId,
};
pub use attachments::{AttachmentUpload, MessageAttachment};
use commands::CommandOperation;
pub use commands::{
    ChatInputCommand, Command, CommandOptionDefinition, CommandScope, ContextMenuCommand,
    RegisteredCommandOption,
};
use guilds::GuildOperation;
pub use guilds::{GuildMember, GuildRole, MemberPage, Permissions, RoleDraft};
pub use messages::{MessageCursor, MessageDraft, MessagePage};
use rate_limits::RateLimits;

const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RateLimitScope {
    Route,
    Shared,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RestError {
    Busy,
    InvalidCredential,
    InvalidCommand,
    InvalidMessage,
    InvalidGuildChange,
    InvalidAttachment,
    Timeout,
    Transport,
    StateUnavailable,
    Http {
        status: u16,
        discord_code: Option<u64>,
    },
    RateLimited {
        scope: RateLimitScope,
        retry_after: Duration,
    },
    BodyTooLarge,
    InvalidResponse,
    IdentityMismatch,
}

impl fmt::Display for RestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("another request is running on this REST client"),
            Self::InvalidCredential => f.write_str("invalid bot authorization header"),
            Self::InvalidCommand => f.write_str("invalid Discord chat input command definition"),
            Self::InvalidMessage => {
                f.write_str("invalid Discord message text, nonce, or page size")
            }
            Self::Timeout => f.write_str("Discord REST request timed out"),
            Self::InvalidGuildChange => f.write_str("invalid Discord guild resource parameters"),
            Self::InvalidAttachment => {
                f.write_str("invalid Discord attachment name, count, or size")
            }
            Self::Transport => f.write_str("Discord REST transport failed"),
            Self::StateUnavailable => f.write_str("Discord REST rate-limit state is unavailable"),
            Self::Http {
                status,
                discord_code: Some(code),
            } => write!(
                f,
                "Discord REST returned HTTP {status} with error code {code}"
            ),
            Self::Http {
                status,
                discord_code: None,
            } => write!(f, "Discord REST returned HTTP {status}"),
            Self::RateLimited { scope, retry_after } => write!(
                f,
                "Discord REST {scope:?} rate limit, retry after {retry_after:?}"
            ),
            Self::BodyTooLarge => f.write_str("Discord REST response exceeds the body limit"),
            Self::InvalidResponse => f.write_str("invalid Discord REST response"),
            Self::IdentityMismatch => {
                f.write_str("Discord REST response identity differs from the requested resource")
            }
        }
    }
}

impl std::error::Error for RestError {}

/// Share one client for a bot token to coordinate its observed rate limits.
///
/// Each call runs synchronously with a 10-second HTTP deadline. Calls that
/// overlap on the same client receive [RestError::Busy]. Talos returns active
/// rate limits to callers and does not automatically retry calls.
/// A timeout, transport error, or malformed response after a write can leave
/// its outcome uncertain. Read authoritative state before retrying a write.
pub struct RestClient {
    application_id: ApplicationId,
    authorization: HeaderValue,
    agent: Agent,
    base: String,
    limits: Mutex<RateLimits>,
    #[cfg(feature = "gateway")]
    pub(crate) identify_admission: Mutex<crate::gateway::IdentifyAdmission>,
}

impl RestClient {
    pub fn new(application: &Application, token: BotToken) -> Result<Self, RestError> {
        Self::with_base(
            application,
            token,
            format!("https://discord.com/api/v{API_VERSION}"),
        )
    }

    fn with_base(
        application: &Application,
        token: BotToken,
        base: String,
    ) -> Result<Self, RestError> {
        let mut authorization = HeaderValue::try_from(format!("Bot {}", token.expose_secret()))
            .map_err(|_| RestError::InvalidCredential)?;
        authorization.set_sensitive(true);
        Ok(Self {
            application_id: application.id(),
            authorization,
            agent: discord_agent(),
            base,
            limits: Mutex::new(RateLimits::default()),
            #[cfg(feature = "gateway")]
            identify_admission: Mutex::default(),
        })
    }

    pub const fn application_id(&self) -> ApplicationId {
        self.application_id
    }

    pub fn current_application(&self) -> Result<ApplicationInfo, RestError> {
        let application: ApplicationInfo = self.get(Route::Application)?;
        check_identity(application.id == self.application_id)?;
        Ok(application)
    }

    pub fn user(&self, id: UserId) -> Result<User, RestError> {
        let user: User = self.get(Route::User(id))?;
        check_identity(user.id == id)?;
        Ok(user)
    }

    pub fn channel(&self, id: ChannelId) -> Result<Channel, RestError> {
        let channel: Channel = self.get(Route::Channel(id))?;
        check_identity(channel.id == id)?;
        Ok(channel)
    }

    pub fn guild(&self, id: GuildId) -> Result<Guild, RestError> {
        let guild: Guild = self.get(Route::Guild(id))?;
        check_identity(guild.id == id)?;
        Ok(guild)
    }

    pub fn message(&self, channel_id: ChannelId, id: MessageId) -> Result<Message, RestError> {
        let message: Message = self.get(Route::Message(channel_id, id))?;
        check_identity(message.id == id && message.channel_id == channel_id)?;
        Ok(message)
    }

    pub fn gateway_bot(&self) -> Result<GatewayBot, RestError> {
        self.get(Route::GatewayBot)
    }

    #[cfg(feature = "gateway")]
    pub(crate) fn gateway_token(&self) -> Result<&str, RestError> {
        self.authorization
            .to_str()
            .ok()
            .and_then(|header| header.strip_prefix("Bot "))
            .ok_or(RestError::InvalidCredential)
    }

    fn get<T: DeserializeOwned>(&self, route: Route) -> Result<T, RestError> {
        self.execute(route, None, |response| decode_body(response.body_mut()))
    }

    fn execute<T>(
        &self,
        route: Route,
        body: Option<Vec<u8>>,
        finish: impl FnOnce(&mut Response<ureq::Body>) -> Result<T, RestError>,
    ) -> Result<T, RestError> {
        self.execute_content(route, body, "application/json", finish)
    }

    fn execute_content<T>(
        &self,
        route: Route,
        body: Option<Vec<u8>>,
        content_type: &str,
        finish: impl FnOnce(&mut Response<ureq::Body>) -> Result<T, RestError>,
    ) -> Result<T, RestError> {
        // Keep one in-flight request through response processing. A 429 can
        // carry its global limit in the body rather than the headers.
        // try_lock provides backpressure without a queue or a sleeping waiter.
        let mut limits = self.limits.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => RestError::Busy,
            TryLockError::Poisoned(_) => RestError::StateUnavailable,
        })?;
        limits.check(route, Instant::now())?;
        let url = format!("{}{}", self.base, route.path());
        let method = route.method();
        let empty_put = body.is_none() && method == Method::PUT;
        let request = Request::builder()
            .method(method)
            .uri(url)
            .header(header::AUTHORIZATION, &self.authorization);
        let mut response = match body {
            Some(body) => self.agent.run(
                request
                    .header(header::CONTENT_TYPE, content_type)
                    .body(body)
                    .map_err(|_| RestError::Transport)?,
            ),
            None => {
                // ureq's HTTP/1.1 PUT defaults to chunked framing without an
                // explicit length. Role grants have an empty request body.
                let request = if empty_put {
                    request.header(header::CONTENT_LENGTH, "0")
                } else {
                    request
                };
                self.agent
                    .run(request.body(()).map_err(|_| RestError::Transport)?)
            }
        }
        .map_err(request_error)?;

        let status = response.status();
        if status.as_u16() == 429 {
            let details = decode_body(response.body_mut()).ok();
            return Err(limits.observe_rejection(
                route,
                response.headers(),
                details,
                Instant::now(),
            ));
        }
        limits.observe(route, response.headers(), Instant::now());
        if !status.is_success() {
            let discord_code = decode_body::<DiscordError>(response.body_mut())
                .ok()
                .and_then(|body| body.code);
            return Err(RestError::Http {
                status: status.as_u16(),
                discord_code,
            });
        }
        finish(&mut response)
    }
}

pub(crate) fn discord_agent() -> Agent {
    Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(REQUEST_TIMEOUT))
        .user_agent(concat!(
            "DiscordBot (https://github.com/aliceblackrose/talos, ",
            env!("CARGO_PKG_VERSION"),
            ")"
        ))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .unversioned_rustls_crypto_provider(crate::tls::provider())
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .new_agent()
}

pub(crate) fn decode_body<T: DeserializeOwned>(body: &mut ureq::Body) -> Result<T, RestError> {
    let bytes = body
        .with_config()
        .limit(MAX_RESPONSE_BYTES)
        .read_to_vec()
        .map_err(request_error)?;
    serde_json::from_slice(&bytes).map_err(|_| RestError::InvalidResponse)
}

fn expect_no_content(response: &mut Response<ureq::Body>) -> Result<(), RestError> {
    if response.status() == ureq::http::StatusCode::NO_CONTENT {
        Ok(())
    } else {
        Err(RestError::InvalidResponse)
    }
}

pub(crate) fn request_error(error: ureq::Error) -> RestError {
    match error {
        ureq::Error::Timeout(_) => RestError::Timeout,
        ureq::Error::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            RestError::Timeout
        }
        ureq::Error::BodyExceedsLimit(_) => RestError::BodyTooLarge,
        _ => RestError::Transport,
    }
}

fn check_identity(matches: bool) -> Result<(), RestError> {
    if matches {
        Ok(())
    } else {
        Err(RestError::IdentityMismatch)
    }
}

#[derive(Deserialize)]
struct DiscordError {
    code: Option<u64>,
}

#[derive(Clone, Copy)]
enum Route {
    Application,
    User(UserId),
    Channel(ChannelId),
    Guild(GuildId),
    GuildResource(GuildId, GuildOperation),
    Message(ChannelId, MessageId),
    ListMessages(ChannelId, MessagePage),
    CreateMessage(ChannelId),
    UpdateMessage(ChannelId, MessageId),
    DeleteMessage(ChannelId, MessageId),
    Commands(ApplicationId, CommandScope, CommandOperation),
    GatewayBot,
}

impl Route {
    fn method(self) -> Method {
        match self {
            Self::Commands(_, _, CommandOperation::Create) => Method::POST,
            Self::Commands(_, _, CommandOperation::Update(_)) => Method::PATCH,
            Self::Commands(_, _, CommandOperation::Delete(_)) => Method::DELETE,
            Self::CreateMessage(_) => Method::POST,
            Self::UpdateMessage(_, _) => Method::PATCH,
            Self::DeleteMessage(_, _) => Method::DELETE,
            Self::GuildResource(_, operation) => operation.method(),
            _ => Method::GET,
        }
    }

    fn path(self) -> String {
        match self {
            Self::Application => "/applications/@me".into(),
            Self::User(id) => format!("/users/{id}"),
            Self::Channel(id) => format!("/channels/{id}"),
            Self::Guild(id) => format!("/guilds/{id}"),
            Self::GuildResource(id, operation) => operation.path(id),
            Self::Message(channel, id)
            | Self::UpdateMessage(channel, id)
            | Self::DeleteMessage(channel, id) => {
                format!("/channels/{channel}/messages/{id}")
            }
            Self::ListMessages(channel, page) => page.path(channel),
            Self::CreateMessage(channel) => format!("/channels/{channel}/messages"),
            Self::Commands(id, scope, operation) => operation.path(id, scope),
            Self::GatewayBot => "/gateway/bot".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct ApplicationInfo {
    pub id: ApplicationId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct User {
    pub id: UserId,
    pub username: String,
    pub global_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Channel {
    pub id: ChannelId,
    pub guild_id: Option<GuildId>,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Guild {
    pub id: GuildId,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Message {
    pub id: MessageId,
    pub channel_id: ChannelId,
    pub author: User,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<MessageAttachment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct GatewayBot {
    pub url: String,
    pub shards: u32,
    pub session_start_limit: SessionStartLimit,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct SessionStartLimit {
    pub total: u32,
    pub remaining: u32,
    pub reset_after: u64,
    pub max_concurrency: u32,
}
