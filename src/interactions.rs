//! Verify Discord's signed HTTP requests and produce initial callbacks.

use std::{
    fmt,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ed25519_compact::{PublicKey, Signature};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use serde_json::value::RawValue;

use crate::{Application, ApplicationId, CommandId, InteractionId, credentials::decode_hex};

#[cfg(test)]
mod tests;

/// Maximum raw request body size accepted by the verifier.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
const SIGNATURE_WINDOW: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InteractionError {
    MissingKey,
    InvalidKey,
    BodyTooLarge,
    InvalidSignature,
    ExpiredSignature,
    InvalidClock,
    InvalidPayload,
    ApplicationMismatch,
    UnsupportedInteraction,
    InvalidContent,
}

impl InteractionError {
    /// HTTP response status for rejecting an inbound request.
    pub const fn http_status(self) -> u16 {
        match self {
            Self::BodyTooLarge => 413,
            Self::InvalidSignature | Self::ExpiredSignature | Self::ApplicationMismatch => 401,
            Self::InvalidPayload | Self::UnsupportedInteraction => 400,
            Self::MissingKey | Self::InvalidKey | Self::InvalidClock | Self::InvalidContent => 500,
        }
    }
}

impl fmt::Display for InteractionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingKey => "missing interaction verification key",
            Self::InvalidKey => "invalid Ed25519 interaction verification key",
            Self::BodyTooLarge => "interaction body exceeds the configured limit",
            Self::InvalidSignature => "invalid interaction signature or timestamp",
            Self::ExpiredSignature => "interaction timestamp is outside the allowed clock window",
            Self::InvalidClock => "system time is before the Unix epoch",
            Self::InvalidPayload => "invalid interaction payload",
            Self::ApplicationMismatch => "interaction belongs to another application",
            Self::UnsupportedInteraction => "unsupported interaction type",
            Self::InvalidContent => "response content must contain 1 to 2000 characters",
        })
    }
}

impl std::error::Error for InteractionError {}

/// A verified inbound interaction. Command tokens are excluded from this API.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Interaction {
    Ping,
    Command(ApplicationCommand),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationCommand {
    pub interaction_id: InteractionId,
    pub command_id: CommandId,
    pub name: String,
    pub options: Vec<CommandOption>,
}

/// One command option with its Discord-defined type and JSON value.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct CommandOption {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: u8,
    pub value: Option<serde_json::Value>,
    #[serde(default)]
    pub options: Vec<Self>,
}

/// Verifies input for exactly one configured application.
pub struct InteractionVerifier {
    application_id: ApplicationId,
    key: PublicKey,
}

impl InteractionVerifier {
    /// Builds the verifier at server startup and rejects missing or weak keys.
    pub fn new(application: &Application) -> Result<Self, InteractionError> {
        let key = application
            .interaction_public_key()
            .ok_or(InteractionError::MissingKey)?;
        let key = PublicKey::new(*key.as_bytes());
        key.validate().map_err(|_| InteractionError::InvalidKey)?;
        Ok(Self {
            application_id: application.id(),
            key,
        })
    }

    /// Accepts the single values of X-Signature-Ed25519 and
    /// X-Signature-Timestamp and the original, unmodified request body.
    ///
    /// The HTTP adapter should enforce the body cap while reading, reject
    /// duplicate signature headers, and respond within Discord's 3-second
    /// deadline. Applications with side effects should deduplicate deliveries
    /// by interaction ID, since valid signatures can be replayed within
    /// the five-minute clock window.
    pub fn verify(
        &self,
        signature: &str,
        timestamp: &str,
        body: &[u8],
    ) -> Result<Interaction, InteractionError> {
        self.verify_at(signature, timestamp, body, SystemTime::now())
    }

    fn verify_at(
        &self,
        signature: &str,
        timestamp: &str,
        body: &[u8],
        now: SystemTime,
    ) -> Result<Interaction, InteractionError> {
        if body.len() > MAX_BODY_BYTES {
            return Err(InteractionError::BodyTooLarge);
        }
        let signature = decode_hex(signature).ok_or(InteractionError::InvalidSignature)?;
        if timestamp.is_empty()
            || timestamp.len() > 20
            || !timestamp.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(InteractionError::InvalidSignature);
        }
        let unix_seconds = timestamp
            .parse()
            .map_err(|_| InteractionError::InvalidSignature)?;
        let now = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| InteractionError::InvalidClock)?;
        if now.abs_diff(Duration::from_secs(unix_seconds)) > SIGNATURE_WINDOW {
            return Err(InteractionError::ExpiredSignature);
        }

        let mut verification = self
            .key
            .verify_incremental(&Signature::new(signature))
            .map_err(|_| InteractionError::InvalidSignature)?;
        verification.absorb(timestamp.as_bytes());
        verification.absorb(body);
        verification
            .verify()
            .map_err(|_| InteractionError::InvalidSignature)?;

        let payload: WireInteraction<'_> =
            serde_json::from_slice(body).map_err(|_| InteractionError::InvalidPayload)?;
        if payload.application_id != self.application_id {
            return Err(InteractionError::ApplicationMismatch);
        }
        match payload.kind {
            1 => Ok(Interaction::Ping),
            2 => {
                let interaction_id = payload.id.ok_or(InteractionError::InvalidPayload)?;
                let command: WireCommand = serde_json::from_str(
                    payload.data.ok_or(InteractionError::InvalidPayload)?.get(),
                )
                .map_err(|_| InteractionError::InvalidPayload)?;
                if command.kind != 1 {
                    return Err(InteractionError::UnsupportedInteraction);
                }
                if !(1..=32).contains(&command.name.chars().count()) {
                    return Err(InteractionError::InvalidPayload);
                }
                Ok(Interaction::Command(ApplicationCommand {
                    interaction_id,
                    command_id: command.id,
                    name: command.name,
                    options: command.options,
                }))
            }
            _ => Err(InteractionError::UnsupportedInteraction),
        }
    }
}

#[derive(Deserialize)]
struct WireInteraction<'a> {
    #[serde(rename = "type")]
    kind: u8,
    application_id: ApplicationId,
    id: Option<InteractionId>,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct WireCommand {
    id: CommandId,
    name: String,
    #[serde(rename = "type")]
    kind: u8,
    #[serde(default)]
    options: Vec<CommandOption>,
}

/// A validated text reply with mentions disabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandMessage {
    content: String,
    ephemeral: bool,
}

impl CommandMessage {
    pub fn new(content: impl Into<String>) -> Result<Self, InteractionError> {
        let content = content.into();
        if !(1..=2000).contains(&content.chars().count()) {
            return Err(InteractionError::InvalidContent);
        }
        Ok(Self {
            content,
            ephemeral: false,
        })
    }

    pub fn ephemeral(mut self) -> Self {
        self.ephemeral = true;
        self
    }
}

/// Initial HTTP callback. Serialize it as JSON and return HTTP 200.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InteractionResponse {
    Pong,
    Message(CommandMessage),
}

impl Serialize for InteractionResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Message<'a> {
            content: &'a str,
            flags: u8,
            allowed_mentions: AllowedMentions,
        }

        #[derive(Serialize)]
        struct AllowedMentions {
            parse: [(); 0],
        }

        match self {
            Self::Pong => {
                let mut response = serializer.serialize_struct("InteractionResponse", 1)?;
                response.serialize_field("type", &1)?;
                response.end()
            }
            Self::Message(message) => {
                let mut response = serializer.serialize_struct("InteractionResponse", 2)?;
                response.serialize_field("type", &4)?;
                response.serialize_field(
                    "data",
                    &Message {
                        content: &message.content,
                        flags: if message.ephemeral { 1 << 6 } else { 0 },
                        allowed_mentions: AllowedMentions { parse: [] },
                    },
                )?;
                response.end()
            }
        }
    }
}
