//! Verify Discord's signed HTTP requests and produce initial callbacks.

use std::{
    collections::HashSet,
    fmt,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ed25519_compact::{PublicKey, Signature};
use serde::{Deserialize, Serialize, Serializer, ser::SerializeStruct};
use serde_json::value::RawValue;

use crate::{
    Application, ApplicationId, ChannelId, CommandId, GuildId, InteractionId, MessageId, Snowflake,
    UserId,
    commands::{
        CommandChoice, CommandOptionKind, MAX_CHOICES, MAX_INTEGER, MAX_NUMBER, valid_context_name,
        valid_name,
    },
    credentials::decode_hex,
};

mod components;
mod dispatch;
mod lifecycle;
pub use components::{
    ActionRow, Button, ButtonStyle, ComponentAction, ComponentInteraction, CustomId,
    EntitySelectKind, InteractionContext, Modal, ModalField, ModalSubmission, SelectMenu,
    SelectOption, SubmittedText, TextInputStyle,
};
pub use dispatch::CommandDispatcher;
pub use lifecycle::DeferredVisibility;
#[cfg(feature = "interaction-webhooks")]
pub use lifecycle::{InteractionToken, VerifiedInteraction};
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
    InvalidChoices,
    HandlerNotFound,
    DuplicateHandler,
    InvalidComponent,
    ExpiredToken,
}

impl InteractionError {
    /// HTTP response status for rejecting an inbound request.
    pub const fn http_status(self) -> u16 {
        match self {
            Self::BodyTooLarge => 413,
            Self::InvalidSignature
            | Self::ExpiredSignature
            | Self::ApplicationMismatch
            | Self::ExpiredToken => 401,
            Self::InvalidPayload | Self::UnsupportedInteraction | Self::HandlerNotFound => 400,
            Self::MissingKey
            | Self::InvalidKey
            | Self::InvalidClock
            | Self::InvalidContent
            | Self::InvalidChoices
            | Self::DuplicateHandler
            | Self::InvalidComponent => 500,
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
            Self::InvalidChoices => "invalid autocomplete suggestions for the focused option",
            Self::HandlerNotFound => "no handler is registered for the interaction",
            Self::DuplicateHandler => "a handler is already registered for the interaction",
            Self::InvalidComponent => "invalid Discord component or modal definition",
            Self::ExpiredToken => "Discord interaction token expired",
        })
    }
}

impl std::error::Error for InteractionError {}

/// Inbound interaction data. Verified delivery credentials are held separately.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Interaction {
    Ping,
    Command(ApplicationCommand),
    ContextMenu(ContextMenuInteraction),
    Autocomplete(Autocomplete),
    Component(ComponentInteraction),
    ModalSubmit(ModalSubmission),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationCommand {
    pub interaction_id: InteractionId,
    pub command_id: CommandId,
    pub name: String,
    pub options: Vec<CommandOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContextTarget {
    User(UserId),
    Message {
        channel_id: ChannelId,
        message_id: MessageId,
    },
}

/// A signed invocation targeting a user or a message.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContextMenuInteraction {
    pub context: InteractionContext,
    pub command_id: CommandId,
    pub name: String,
    pub target: ContextTarget,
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
    pub focused: bool,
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

    /// Verifies the request and extracts its expiring interaction credential.
    ///
    /// PING and autocomplete deliveries cannot use interaction webhooks.
    #[cfg(feature = "interaction-webhooks")]
    pub fn verify_with_token(
        &self,
        signature: &str,
        timestamp: &str,
        body: &[u8],
    ) -> Result<VerifiedInteraction, InteractionError> {
        self.verify_with_token_at(signature, timestamp, body, SystemTime::now())
    }

    #[cfg(feature = "interaction-webhooks")]
    fn verify_with_token_at(
        &self,
        signature: &str,
        timestamp: &str,
        body: &[u8],
        now: SystemTime,
    ) -> Result<VerifiedInteraction, InteractionError> {
        let (payload, signed_time) = self.authenticate(signature, timestamp, body, now)?;
        let interaction = payload.interaction()?;
        let token = match interaction {
            Interaction::Ping | Interaction::Autocomplete(_) => None,
            _ => Some(InteractionToken::from_delivery(&payload, signed_time, now)?),
        };
        Ok(VerifiedInteraction { interaction, token })
    }

    fn verify_at(
        &self,
        signature: &str,
        timestamp: &str,
        body: &[u8],
        now: SystemTime,
    ) -> Result<Interaction, InteractionError> {
        let (payload, _) = self.authenticate(signature, timestamp, body, now)?;
        payload.interaction()
    }

    fn authenticate<'a>(
        &self,
        signature: &str,
        timestamp: &str,
        body: &'a [u8],
        now: SystemTime,
    ) -> Result<(WireInteraction<'a>, Duration), InteractionError> {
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
        let signed_time = Duration::from_secs(unix_seconds);
        if now.abs_diff(signed_time) > SIGNATURE_WINDOW {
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
        Ok((payload, signed_time))
    }
}

impl WireInteraction<'_> {
    fn interaction(&self) -> Result<Interaction, InteractionError> {
        match self.kind {
            1 => Ok(Interaction::Ping),
            2 | 4 => {
                let interaction_id = self.id.ok_or(InteractionError::InvalidPayload)?;
                let command: WireCommand =
                    serde_json::from_str(self.data.ok_or(InteractionError::InvalidPayload)?.get())
                        .map_err(|_| InteractionError::InvalidPayload)?;
                if self.kind == 2 && matches!(command.kind, 2 | 3) {
                    return self.context_menu(command).map(Interaction::ContextMenu);
                }
                if command.kind != 1 {
                    return Err(InteractionError::UnsupportedInteraction);
                }
                if !valid_name(&command.name) {
                    return Err(InteractionError::InvalidPayload);
                }
                if command.target_id.is_some() {
                    return Err(InteractionError::InvalidPayload);
                }
                validate_options(&command.options, None, self.kind == 4)?;
                let command = ApplicationCommand {
                    interaction_id,
                    command_id: command.id,
                    name: command.name,
                    options: command.options,
                };
                if self.kind == 4 {
                    return Autocomplete::new(command).map(Interaction::Autocomplete);
                }
                Ok(Interaction::Command(command))
            }
            3 | 5 => {
                let data = self.data.ok_or(InteractionError::InvalidPayload)?.get();
                let context = self.context()?;
                if self.kind == 3 {
                    ComponentInteraction::from_payload(context, data).map(Interaction::Component)
                } else {
                    ModalSubmission::from_payload(context, data).map(Interaction::ModalSubmit)
                }
            }
            _ => Err(InteractionError::UnsupportedInteraction),
        }
    }

    fn context_menu(
        &self,
        command: WireCommand,
    ) -> Result<ContextMenuInteraction, InteractionError> {
        if !valid_context_name(&command.name) || !command.options.is_empty() {
            return Err(InteractionError::InvalidPayload);
        }
        let id = command.target_id.ok_or(InteractionError::InvalidPayload)?;
        let target = if command.kind == 2 {
            ContextTarget::User(
                UserId::new(id.get()).map_err(|_| InteractionError::InvalidPayload)?,
            )
        } else {
            let channel = self.channel.as_ref().map(|channel| channel.id);
            if matches!((channel, self.channel_id), (Some(left), Some(right)) if left != right) {
                return Err(InteractionError::InvalidPayload);
            }
            ContextTarget::Message {
                channel_id: channel
                    .or(self.channel_id)
                    .ok_or(InteractionError::InvalidPayload)?,
                message_id: MessageId::new(id.get())
                    .map_err(|_| InteractionError::InvalidPayload)?,
            }
        };
        Ok(ContextMenuInteraction {
            context: self.context()?,
            command_id: command.id,
            name: command.name,
            target,
        })
    }
}

fn validate_options(
    options: &[CommandOption],
    parent: Option<u8>,
    autocomplete: bool,
) -> Result<(), InteractionError> {
    if options.len() > MAX_CHOICES || (parent == Some(2) && options.len() != 1) {
        return Err(InteractionError::InvalidPayload);
    }
    let mut names = HashSet::with_capacity(options.len());
    for option in options {
        if !valid_name(&option.name) || !names.insert(&option.name) {
            return Err(InteractionError::InvalidPayload);
        }
        let branch = match (parent, option.kind) {
            (None, 1 | 2) if options.len() == 1 => true,
            (Some(2), 1) => true,
            (None | Some(1), 3..=11) => false,
            _ => return Err(InteractionError::InvalidPayload),
        };
        if branch {
            if option.focused || option.value.is_some() {
                return Err(InteractionError::InvalidPayload);
            }
            validate_options(&option.options, Some(option.kind), autocomplete)?;
        } else {
            let value = option
                .value
                .as_ref()
                .ok_or(InteractionError::InvalidPayload)?;
            if !option.options.is_empty()
                || (option.focused && !(autocomplete && matches!(option.kind, 3 | 4 | 10)))
                || !valid_option_value(option.kind, value)
            {
                return Err(InteractionError::InvalidPayload);
            }
        }
    }
    Ok(())
}

fn valid_option_value(kind: u8, value: &serde_json::Value) -> bool {
    match kind {
        3 => value
            .as_str()
            .is_some_and(|text| text.chars().count() <= 6000),
        4 => value
            .as_i64()
            .is_some_and(|value| (-MAX_INTEGER..=MAX_INTEGER).contains(&value)),
        5 => value.is_boolean(),
        10 => value
            .as_f64()
            .is_some_and(|value| (-MAX_NUMBER..=MAX_NUMBER).contains(&value)),
        6..=9 | 11 => match value {
            serde_json::Value::String(id) => id.parse::<Snowflake>().is_ok(),
            _ => value.as_u64().is_some_and(|id| Snowflake::new(id).is_ok()),
        },
        _ => false,
    }
}

#[derive(Deserialize)]
struct WireInteraction<'a> {
    #[serde(rename = "type")]
    kind: u8,
    application_id: ApplicationId,
    id: Option<InteractionId>,
    guild_id: Option<GuildId>,
    channel_id: Option<ChannelId>,
    channel: Option<WireChannel>,
    user: Option<WireUser>,
    member: Option<WireMember>,
    message: Option<WireMessage>,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
    #[cfg(feature = "interaction-webhooks")]
    #[serde(borrow)]
    token: Option<&'a RawValue>,
}

impl WireInteraction<'_> {
    fn context(&self) -> Result<InteractionContext, InteractionError> {
        let user = self.user.as_ref().map(|user| user.id);
        let member = self
            .member
            .as_ref()
            .and_then(|member| member.user.as_ref())
            .map(|user| user.id);
        if matches!((user, member), (Some(user), Some(member)) if user != member) {
            return Err(InteractionError::InvalidPayload);
        }
        Ok(InteractionContext {
            interaction_id: self.id.ok_or(InteractionError::InvalidPayload)?,
            user_id: member.or(user).ok_or(InteractionError::InvalidPayload)?,
            guild_id: self.guild_id,
            message_id: self.message.as_ref().map(|message| message.id),
        })
    }
}

#[derive(Deserialize)]
struct WireUser {
    id: UserId,
}

#[derive(Deserialize)]
struct WireMember {
    user: Option<WireUser>,
}

#[derive(Deserialize)]
struct WireMessage {
    id: MessageId,
}

#[derive(Deserialize)]
struct WireChannel {
    id: ChannelId,
}

#[derive(Deserialize)]
struct WireCommand {
    id: CommandId,
    name: String,
    #[serde(rename = "type")]
    kind: u8,
    target_id: Option<Snowflake>,
    #[serde(default)]
    options: Vec<CommandOption>,
}

/// A verified partial invocation with exactly one focused option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Autocomplete {
    command: ApplicationCommand,
    focused: CommandOption,
    choice_kind: CommandOptionKind,
}

impl Autocomplete {
    fn new(command: ApplicationCommand) -> Result<Self, InteractionError> {
        let mut focused = None;
        find_focused(&command.options, &mut focused)?;
        let focused = focused.ok_or(InteractionError::InvalidPayload)?;
        let value = focused
            .value
            .as_ref()
            .ok_or(InteractionError::InvalidPayload)?;
        let choice_kind = match focused.kind {
            3 if value.is_string() => CommandOptionKind::String,
            4 if value.as_i64().is_some() => CommandOptionKind::Integer,
            10 if value.is_number() => CommandOptionKind::Number,
            _ => return Err(InteractionError::InvalidPayload),
        };
        let focused = focused.clone();
        Ok(Self {
            command,
            focused,
            choice_kind,
        })
    }

    pub const fn command(&self) -> &ApplicationCommand {
        &self.command
    }

    pub const fn focused_option(&self) -> &CommandOption {
        &self.focused
    }

    pub fn respond(
        &self,
        choices: Vec<CommandChoice>,
    ) -> Result<InteractionResponse, InteractionError> {
        if choices.len() > MAX_CHOICES
            || !choices
                .iter()
                .all(|choice| self.choice_kind.accepts_choice(choice))
        {
            return Err(InteractionError::InvalidChoices);
        }
        Ok(InteractionResponse::Autocomplete(AutocompleteChoices(
            choices,
        )))
    }
}

fn find_focused<'a>(
    options: &'a [CommandOption],
    focused: &mut Option<&'a CommandOption>,
) -> Result<(), InteractionError> {
    for option in options {
        if option.focused && (!option.options.is_empty() || focused.replace(option).is_some()) {
            return Err(InteractionError::InvalidPayload);
        }
        find_focused(&option.options, focused)?;
    }
    Ok(())
}

/// Suggestions whose type and count were checked against the focused option.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutocompleteChoices(Vec<CommandChoice>);

/// A validated text reply with mentions disabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandMessage {
    content: String,
    ephemeral: bool,
    components: Vec<ActionRow>,
}

impl CommandMessage {
    pub fn new(content: impl Into<String>) -> Result<Self, InteractionError> {
        let content = content.into();
        validate_content(&content)?;
        Ok(Self {
            content,
            ephemeral: false,
            components: Vec::new(),
        })
    }

    pub fn ephemeral(mut self) -> Self {
        self.ephemeral = true;
        self
    }

    pub fn with_components(mut self, rows: Vec<ActionRow>) -> Result<Self, InteractionError> {
        components::validate_rows(&rows)?;
        self.components = rows;
        Ok(self)
    }
}

/// Changes the message attached to a component interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageUpdate {
    content: Option<String>,
    components: Option<Vec<ActionRow>>,
}

impl MessageUpdate {
    pub fn new(content: impl Into<String>) -> Result<Self, InteractionError> {
        let content = content.into();
        validate_content(&content)?;
        Ok(Self {
            content: Some(content),
            components: None,
        })
    }

    /// Replaces just the action rows. An empty list removes every row.
    pub fn replace_components(rows: Vec<ActionRow>) -> Result<Self, InteractionError> {
        Self {
            content: None,
            components: None,
        }
        .with_components(rows)
    }

    pub fn with_components(mut self, rows: Vec<ActionRow>) -> Result<Self, InteractionError> {
        components::validate_rows(&rows)?;
        self.components = Some(rows);
        Ok(self)
    }
}

fn validate_content(content: &str) -> Result<(), InteractionError> {
    if !(1..=2000).contains(&content.chars().count()) {
        return Err(InteractionError::InvalidContent);
    }
    Ok(())
}

/// Replies valid for a slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CommandResponse {
    Message(CommandMessage),
    Modal(Modal),
    Deferred(DeferredVisibility),
}

/// Replies valid for a modal submission.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModalResponse {
    Message(CommandMessage),
    Deferred(DeferredVisibility),
}

/// Replies valid for a button or select interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ComponentResponse {
    Message(CommandMessage),
    UpdateMessage(MessageUpdate),
    Modal(Modal),
    Deferred(DeferredVisibility),
    DeferredUpdate,
}

impl From<CommandResponse> for InteractionResponse {
    fn from(response: CommandResponse) -> Self {
        match response {
            CommandResponse::Message(message) => Self::Message(message),
            CommandResponse::Modal(modal) => Self::Modal(modal),
            CommandResponse::Deferred(visibility) => Self::Deferred(visibility),
        }
    }
}

impl From<ModalResponse> for InteractionResponse {
    fn from(response: ModalResponse) -> Self {
        match response {
            ModalResponse::Message(message) => Self::Message(message),
            ModalResponse::Deferred(visibility) => Self::Deferred(visibility),
        }
    }
}

impl From<ComponentResponse> for InteractionResponse {
    fn from(response: ComponentResponse) -> Self {
        match response {
            ComponentResponse::Message(message) => Self::Message(message),
            ComponentResponse::UpdateMessage(message) => Self::UpdateMessage(message),
            ComponentResponse::Modal(modal) => Self::Modal(modal),
            ComponentResponse::Deferred(visibility) => Self::Deferred(visibility),
            ComponentResponse::DeferredUpdate => Self::DeferredUpdate,
        }
    }
}

/// Initial HTTP callback. Serialize it as JSON and return HTTP 200.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InteractionResponse {
    Pong,
    Message(CommandMessage),
    Autocomplete(AutocompleteChoices),
    UpdateMessage(MessageUpdate),
    Modal(Modal),
    Deferred(DeferredVisibility),
    DeferredUpdate,
}

impl Serialize for InteractionResponse {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Suggestions<'a> {
            choices: &'a [CommandChoice],
        }

        match self {
            Self::Pong | Self::Deferred(DeferredVisibility::Public) | Self::DeferredUpdate => {
                let kind = match self {
                    Self::Pong => 1,
                    Self::DeferredUpdate => 6,
                    _ => 5,
                };
                let mut response = serializer.serialize_struct("InteractionResponse", 1)?;
                response.serialize_field("type", &kind)?;
                response.end()
            }
            Self::Deferred(DeferredVisibility::Ephemeral) => {
                serialize_callback(serializer, 5, &serde_json::json!({"flags": 64}))
            }
            Self::Message(message) => serialize_callback(serializer, 4, message),
            Self::Autocomplete(choices) => serialize_callback(
                serializer,
                8,
                &Suggestions {
                    choices: &choices.0,
                },
            ),
            Self::UpdateMessage(message) => serialize_callback(serializer, 7, message),
            Self::Modal(modal) => serialize_callback(serializer, 9, modal),
        }
    }
}

#[derive(Serialize)]
struct MessageData<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    flags: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    components: Option<&'a [ActionRow]>,
    allowed_mentions: AllowedMentions,
}

#[derive(Serialize)]
struct AllowedMentions {
    parse: [(); 0],
}

impl Serialize for CommandMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        MessageData {
            content: Some(&self.content),
            flags: Some(if self.ephemeral { 64 } else { 0 }),
            components: (!self.components.is_empty()).then_some(&self.components),
            allowed_mentions: AllowedMentions { parse: [] },
        }
        .serialize(serializer)
    }
}

impl Serialize for MessageUpdate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        MessageData {
            content: self.content.as_deref(),
            flags: None,
            components: self.components.as_deref(),
            allowed_mentions: AllowedMentions { parse: [] },
        }
        .serialize(serializer)
    }
}

fn serialize_callback<S: Serializer>(
    serializer: S,
    kind: u8,
    data: &impl Serialize,
) -> Result<S::Ok, S::Error> {
    let mut response = serializer.serialize_struct("InteractionResponse", 2)?;
    response.serialize_field("type", &kind)?;
    response.serialize_field("data", data)?;
    response.end()
}
