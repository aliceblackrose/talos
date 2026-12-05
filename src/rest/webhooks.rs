use std::{
    cell::Cell,
    fmt,
    sync::{Mutex, TryLockError},
    time::{Duration, Instant},
};

use curl::easy::{Easy, List};
use serde::{Serialize, de::DeserializeOwned};
use ureq::http::{HeaderMap, HeaderName, HeaderValue, Method};

use crate::{
    API_VERSION, Application, ApplicationId, MessageId,
    interactions::{CommandMessage, InteractionResponse, InteractionToken, MessageUpdate},
};

use super::{
    DiscordError, MAX_RESPONSE_BYTES, Message, REQUEST_TIMEOUT, RestError,
    rate_limits::{RateLimits, RateRoute, WebhookRoute},
};

#[cfg(test)]
mod tests;

const MAX_HEADER_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WebhookError {
    ApplicationMismatch,
    Expired,
    UnsupportedCallback,
    OriginalPending,
    Rest(RestError),
}

impl fmt::Display for WebhookError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApplicationMismatch => {
                f.write_str("interaction credential belongs to another application")
            }
            Self::Expired => f.write_str("interaction credential expired"),
            Self::UnsupportedCallback => {
                f.write_str("callback does not create a message response session")
            }
            Self::OriginalPending => {
                f.write_str("finish the deferred original response before creating a follow-up")
            }
            Self::Rest(error) => write!(f, "interaction webhook request failed: {error}"),
        }
    }
}

impl std::error::Error for WebhookError {}

impl From<RestError> for WebhookError {
    fn from(error: RestError) -> Self {
        Self::Rest(error)
    }
}

/// Client for token-authenticated interaction webhooks. No bot token is needed.
pub struct InteractionWebhooks {
    application: ApplicationId,
    origin: String,
    limits: Mutex<RateLimits>,
}

impl InteractionWebhooks {
    pub fn new(application: &Application) -> Self {
        Self::with_origin(
            application.id(),
            format!("https://discord.com/api/v{API_VERSION}"),
        )
    }

    fn with_origin(application: ApplicationId, origin: String) -> Self {
        Self {
            application,
            origin,
            limits: Mutex::default(),
        }
    }

    /// Opens a response session after the HTTP adapter has delivered the callback
    /// for this token. Only Discord can confirm receipt of the initial callback.
    pub fn after_callback(
        &self,
        token: InteractionToken,
        callback: &InteractionResponse,
    ) -> Result<InteractionResponseSession<'_>, WebhookError> {
        if token.application_id() != self.application {
            return Err(WebhookError::ApplicationMismatch);
        }
        if token.expires_in().is_zero() {
            return Err(WebhookError::Expired);
        }
        let pending_original = match callback {
            InteractionResponse::Deferred(_) => true,
            InteractionResponse::Message(_)
            | InteractionResponse::UpdateMessage(_)
            | InteractionResponse::DeferredUpdate => false,
            _ => return Err(WebhookError::UnsupportedCallback),
        };
        Ok(InteractionResponseSession {
            client: self,
            token,
            pending_original,
        })
    }

    fn execute(
        &self,
        token: &InteractionToken,
        operation: WebhookRoute,
        message: Option<MessageId>,
        method: Method,
        body: impl Serialize,
    ) -> Result<Vec<u8>, WebhookError> {
        let remaining = token.expires_in();
        if remaining < Duration::from_millis(1) {
            return Err(WebhookError::Expired);
        }
        let route = RateRoute::webhook(token.interaction_id(), operation);
        let mut limits = self.limits.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => RestError::Busy,
            TryLockError::Poisoned(_) => RestError::StateUnavailable,
        })?;
        limits.check(route, Instant::now())?;

        let mut url = format!(
            "{}/webhooks/{}/{}",
            self.origin,
            self.application,
            token.secret()
        );
        if operation != WebhookRoute::Create {
            let message = message.map_or_else(|| "@original".to_owned(), |id| id.to_string());
            url.push_str("/messages/");
            url.push_str(&message);
        }

        // The credential is part of Discord's URL. ureq can include the path
        // in trace output. Keep this request on a transport with per-handle
        // control of wire logging, and do not propagate libcurl error strings.
        let mut curl = Easy::new();
        curl.verbose(false).map_err(transport_error)?;
        curl.url(&url).map_err(transport_error)?;
        curl.follow_location(false).map_err(transport_error)?;
        curl.ssl_verify_peer(true).map_err(transport_error)?;
        curl.ssl_verify_host(true).map_err(transport_error)?;
        curl.timeout(remaining.min(REQUEST_TIMEOUT))
            .map_err(transport_error)?;
        curl.useragent(concat!(
            "DiscordBot (https://github.com/aliceblackrose/talos, ",
            env!("CARGO_PKG_VERSION"),
            ")"
        ))
        .map_err(transport_error)?;
        if method == Method::POST || method == Method::PATCH {
            let mut headers = List::new();
            headers
                .append("Content-Type: application/json")
                .map_err(transport_error)?;
            curl.http_headers(headers).map_err(transport_error)?;
            let data = serde_json::to_vec(&body).map_err(|_| RestError::InvalidResponse)?;
            curl.post_fields_copy(&data).map_err(transport_error)?;
        }
        curl.custom_request(method.as_str())
            .map_err(transport_error)?;

        let oversized = Cell::new(false);
        let mut header_bytes = 0;
        let mut headers = HeaderMap::new();
        let mut response = Vec::new();
        let result = {
            let mut transfer = curl.transfer();
            transfer
                .header_function(|line| {
                    header_bytes += line.len();
                    if header_bytes > MAX_HEADER_BYTES {
                        oversized.set(true);
                        return false;
                    }
                    if line.starts_with(b"HTTP/") {
                        headers.clear();
                    } else if let Some((name, value)) = header_parts(line) {
                        headers.insert(name, value);
                    }
                    true
                })
                .map_err(transport_error)?;
            transfer
                .write_function(|bytes| {
                    if (response.len() + bytes.len()) as u64 > MAX_RESPONSE_BYTES {
                        oversized.set(true);
                        return Ok(0);
                    }
                    response.extend_from_slice(bytes);
                    Ok(bytes.len())
                })
                .map_err(transport_error)?;
            transfer.perform()
        };
        if oversized.get() {
            return Err(RestError::BodyTooLarge.into());
        }
        result.map_err(transport_error)?;
        let status = u16::try_from(curl.response_code().map_err(transport_error)?)
            .map_err(|_| RestError::InvalidResponse)?;
        let now = Instant::now();
        if status == 429 {
            return Err(limits
                .observe_rejection(route, &headers, serde_json::from_slice(&response).ok(), now)
                .into());
        }
        limits.observe(route, &headers, now);
        if !(200..300).contains(&status) {
            let discord_code = serde_json::from_slice::<DiscordError>(&response)
                .ok()
                .and_then(|body| body.code);
            return Err(RestError::Http {
                status,
                discord_code,
            }
            .into());
        }
        if method == Method::DELETE && status != 204 {
            return Err(RestError::InvalidResponse.into());
        }
        Ok(response)
    }
}

/// Follow-up and original-message operations for one acknowledged interaction.
pub struct InteractionResponseSession<'a> {
    client: &'a InteractionWebhooks,
    token: InteractionToken,
    pending_original: bool,
}

impl InteractionResponseSession<'_> {
    pub fn original(&self) -> Result<Message, WebhookError> {
        self.message(WebhookRoute::Read(false), None, Method::GET, ())
    }

    pub fn edit_original(&mut self, changes: &MessageUpdate) -> Result<Message, WebhookError> {
        let message = self.message(WebhookRoute::Edit(false), None, Method::PATCH, changes)?;
        self.pending_original = false;
        Ok(message)
    }

    pub fn delete_original(&self) -> Result<(), WebhookError> {
        self.delete(WebhookRoute::Delete(false), None)
    }

    pub fn create_followup(&self, message: &CommandMessage) -> Result<Message, WebhookError> {
        if self.pending_original {
            return Err(WebhookError::OriginalPending);
        }
        self.message(WebhookRoute::Create, None, Method::POST, message)
    }

    pub fn followup(&self, id: MessageId) -> Result<Message, WebhookError> {
        self.message(WebhookRoute::Read(true), Some(id), Method::GET, ())
    }

    pub fn edit_followup(
        &self,
        id: MessageId,
        changes: &MessageUpdate,
    ) -> Result<Message, WebhookError> {
        self.message(WebhookRoute::Edit(true), Some(id), Method::PATCH, changes)
    }

    pub fn delete_followup(&self, id: MessageId) -> Result<(), WebhookError> {
        self.delete(WebhookRoute::Delete(true), Some(id))
    }

    fn message(
        &self,
        operation: WebhookRoute,
        id: Option<MessageId>,
        method: Method,
        body: impl Serialize,
    ) -> Result<Message, WebhookError> {
        let response = self
            .client
            .execute(&self.token, operation, id, method, body)?;
        let message: Message = parse_body(&response)?;
        if id.is_some_and(|id| id != message.id) {
            return Err(RestError::IdentityMismatch.into());
        }
        Ok(message)
    }

    fn delete(&self, operation: WebhookRoute, id: Option<MessageId>) -> Result<(), WebhookError> {
        self.client
            .execute(&self.token, operation, id, Method::DELETE, ())
            .map(|_| ())
    }
}

fn parse_body<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, RestError> {
    serde_json::from_slice(bytes).map_err(|_| RestError::InvalidResponse)
}

fn header_parts(line: &[u8]) -> Option<(HeaderName, HeaderValue)> {
    let index = line.iter().position(|byte| *byte == b':')?;
    let name = HeaderName::from_bytes(&line[..index]).ok()?;
    if name != "retry-after" && !name.as_str().starts_with("x-ratelimit-") {
        return None;
    }
    let value = HeaderValue::from_bytes(line[index + 1..].trim_ascii()).ok()?;
    Some((name, value))
}

fn transport_error(error: curl::Error) -> RestError {
    if error.is_operation_timedout() {
        RestError::Timeout
    } else {
        RestError::Transport
    }
}
