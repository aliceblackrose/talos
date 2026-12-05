use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{
    ApplicationId, CommandId, GuildId,
    commands::{
        CommandChoice, CommandOptionKind, ContextCommandKind, MAX_CHOICES, valid_context_name,
        valid_name,
    },
    installation::{InstallationContext, InteractionSurface},
};

use super::{RestClient, RestError, Route, check_identity, decode_body, expect_no_content};

const CHAT_INPUT: u8 = 1;
const MAX_OPTIONS: usize = 25;
const MAX_COMMAND_CHARACTERS: usize = 8000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandScope {
    Global,
    Guild(GuildId),
}

impl CommandScope {
    pub const fn guild_id(self) -> Option<GuildId> {
        match self {
            Self::Global => None,
            Self::Guild(id) => Some(id),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum CommandOperation {
    List,
    Create,
    Get(CommandId),
    Update(CommandId),
    Delete(CommandId),
}

impl CommandOperation {
    pub(super) fn path(self, id: ApplicationId, scope: CommandScope) -> String {
        let mut path = match scope {
            CommandScope::Global => format!("/applications/{id}/commands"),
            CommandScope::Guild(guild) => format!("/applications/{id}/guilds/{guild}/commands"),
        };
        if let Self::Get(command) | Self::Update(command) | Self::Delete(command) = self {
            path.push('/');
            path.push_str(&command.to_string());
        }
        path
    }
}

impl RestClient {
    pub fn global_commands(&self) -> Result<Vec<Command>, RestError> {
        self.commands(CommandScope::Global)
    }

    /// Creates or replaces a global chat input command of the same name.
    pub fn create_global_command(&self, command: &ChatInputCommand) -> Result<Command, RestError> {
        self.create_command(CommandScope::Global, command)
    }

    pub fn commands(&self, scope: CommandScope) -> Result<Vec<Command>, RestError> {
        let commands: Vec<Command> = self.get(self.command_route(scope, CommandOperation::List))?;
        check_identity(
            commands
                .iter()
                .all(|command| self.matches_scope(command, scope)),
        )?;
        Ok(commands)
    }

    pub fn command(&self, scope: CommandScope, id: CommandId) -> Result<Command, RestError> {
        let command: Command = self.get(self.command_route(scope, CommandOperation::Get(id)))?;
        check_identity(self.matches_scope(&command, scope) && command.id == id)?;
        Ok(command)
    }

    /// Creates or replaces a chat input command of the same name in the given scope.
    pub fn create_command(
        &self,
        scope: CommandScope,
        command: &ChatInputCommand,
    ) -> Result<Command, RestError> {
        let body = serde_json::to_vec(command).map_err(|_| RestError::InvalidCommand)?;
        self.write_command(
            scope,
            CommandOperation::Create,
            &command.name,
            CHAT_INPUT,
            &command.availability,
            body,
        )
    }

    /// Replaces a chat input command's name, description and options.
    ///
    /// Reads the target first to verify its type. A definition with no options
    /// clears the previous options.
    pub fn update_command(
        &self,
        scope: CommandScope,
        id: CommandId,
        command: &ChatInputCommand,
    ) -> Result<Command, RestError> {
        #[derive(Serialize)]
        struct Update<'a> {
            name: &'a str,
            description: &'a str,
            options: &'a [CommandOptionDefinition],
            #[serde(flatten)]
            availability: &'a Availability,
        }

        let body = serde_json::to_vec(&Update {
            name: &command.name,
            description: &command.description,
            options: &command.options,
            availability: &command.availability,
        })
        .map_err(|_| RestError::InvalidCommand)?;
        self.write_command(
            scope,
            CommandOperation::Update(id),
            &command.name,
            CHAT_INPUT,
            &command.availability,
            body,
        )
    }

    /// Creates or replaces a user or message context-menu command.
    pub fn create_context_command(
        &self,
        scope: CommandScope,
        command: &ContextMenuCommand,
    ) -> Result<Command, RestError> {
        let body = serde_json::to_vec(command).map_err(|_| RestError::InvalidCommand)?;
        self.write_command(
            scope,
            CommandOperation::Create,
            &command.name,
            command.kind as u8,
            &command.availability,
            body,
        )
    }

    /// Replaces the context-menu command's name and explicitly supplied availability.
    /// Reads the target first to verify its type.
    pub fn update_context_command(
        &self,
        scope: CommandScope,
        id: CommandId,
        command: &ContextMenuCommand,
    ) -> Result<Command, RestError> {
        #[derive(Serialize)]
        struct Update<'a> {
            name: &'a str,
            #[serde(flatten)]
            availability: &'a Availability,
        }
        let body = serde_json::to_vec(&Update {
            name: &command.name,
            availability: &command.availability,
        })
        .map_err(|_| RestError::InvalidCommand)?;
        self.write_command(
            scope,
            CommandOperation::Update(id),
            &command.name,
            command.kind as u8,
            &command.availability,
            body,
        )
    }

    /// Deletes a command by its explicit ID within the given scope.
    pub fn delete_command(&self, scope: CommandScope, id: CommandId) -> Result<(), RestError> {
        self.execute(
            self.command_route(scope, CommandOperation::Delete(id)),
            None,
            expect_no_content,
        )
    }

    fn write_command(
        &self,
        scope: CommandScope,
        operation: CommandOperation,
        name: &str,
        kind: u8,
        availability: &Availability,
        body: Vec<u8>,
    ) -> Result<Command, RestError> {
        if matches!(scope, CommandScope::Guild(_)) && *availability != Availability::default() {
            return Err(RestError::InvalidCommand);
        }
        if let CommandOperation::Update(id) = operation {
            check_identity(self.command(scope, id)?.kind == kind)?;
        }
        let command: Command = self.execute(
            self.command_route(scope, operation),
            Some(body),
            |response| decode_body(response.body_mut()),
        )?;
        check_identity(
            self.matches_scope(&command, scope)
                && command.name == name
                && command.kind == kind
                && !matches!(operation, CommandOperation::Update(id) if id != command.id),
        )?;
        Ok(command)
    }

    fn command_route(&self, scope: CommandScope, operation: CommandOperation) -> Route {
        Route::Commands(self.application_id, scope, operation)
    }

    fn matches_scope(&self, command: &Command, scope: CommandScope) -> bool {
        command.application_id == self.application_id && command.guild_id == scope.guild_id()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct Command {
    pub id: CommandId,
    pub application_id: ApplicationId,
    pub guild_id: Option<GuildId>,
    pub name: String,
    pub description: String,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub options: Vec<RegisteredCommandOption>,
}

/// An option returned by Discord. Types and choices retain their wire representation.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct RegisteredCommandOption {
    pub name: String,
    pub description: String,
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub autocomplete: bool,
    #[serde(default)]
    pub choices: Vec<serde_json::Value>,
    #[serde(default)]
    pub options: Vec<Self>,
}

/// Registration data for a global or guild slash command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChatInputCommand {
    #[serde(rename = "type")]
    kind: u8,
    name: String,
    description: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    options: Vec<CommandOptionDefinition>,
    #[serde(flatten)]
    availability: Availability,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
struct Availability {
    #[serde(skip_serializing_if = "Option::is_none")]
    integration_types: Option<Vec<InstallationContext>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contexts: Option<Vec<InteractionSurface>>,
}

impl Availability {
    fn new(
        installations: Vec<InstallationContext>,
        surfaces: Vec<InteractionSurface>,
    ) -> Result<Self, RestError> {
        if !(1..=2).contains(&installations.len())
            || !(1..=3).contains(&surfaces.len())
            || installations.len() != installations.iter().collect::<HashSet<_>>().len()
            || surfaces.len() != surfaces.iter().collect::<HashSet<_>>().len()
            || (surfaces.contains(&InteractionSurface::PrivateChannel)
                && !installations.contains(&InstallationContext::User))
        {
            return Err(RestError::InvalidCommand);
        }
        Ok(Self {
            integration_types: Some(installations),
            contexts: Some(surfaces),
        })
    }
}

/// Registration data for a user or message context-menu command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextMenuCommand {
    #[serde(rename = "type")]
    kind: ContextCommandKind,
    name: String,
    #[serde(flatten)]
    availability: Availability,
}

impl ContextMenuCommand {
    pub fn new(kind: ContextCommandKind, name: impl Into<String>) -> Result<Self, RestError> {
        let name = name.into();
        if !valid_context_name(&name) {
            return Err(RestError::InvalidCommand);
        }
        Ok(Self {
            kind,
            name,
            availability: Availability::default(),
        })
    }

    /// Sets the supported installation kinds and surfaces of a global command.
    pub fn for_contexts(
        mut self,
        installations: Vec<InstallationContext>,
        surfaces: Vec<InteractionSurface>,
    ) -> Result<Self, RestError> {
        self.availability = Availability::new(installations, surfaces)?;
        Ok(self)
    }
}

impl ChatInputCommand {
    pub fn new(name: impl Into<String>, description: impl Into<String>) -> Result<Self, RestError> {
        let (name, description) = validate_labels(name.into(), description.into())?;
        Ok(Self {
            kind: CHAT_INPUT,
            name,
            description,
            options: Vec::new(),
            availability: Availability::default(),
        })
    }

    pub fn with_options(
        mut self,
        options: Vec<CommandOptionDefinition>,
    ) -> Result<Self, RestError> {
        validate_options(&options, None)?;
        let characters = self.name.chars().count()
            + self.description.chars().count()
            + options
                .iter()
                .map(CommandOptionDefinition::text_size)
                .sum::<usize>();
        if characters > MAX_COMMAND_CHARACTERS {
            return Err(RestError::InvalidCommand);
        }
        self.options = options;
        Ok(self)
    }

    /// Sets the supported installation kinds and surfaces of a global command.
    pub fn for_contexts(
        mut self,
        installations: Vec<InstallationContext>,
        surfaces: Vec<InteractionSurface>,
    ) -> Result<Self, RestError> {
        self.availability = Availability::new(installations, surfaces)?;
        Ok(self)
    }
}

/// Registration data for one slash-command option, subcommand, or group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandOptionDefinition {
    #[serde(rename = "type")]
    kind: CommandOptionKind,
    name: String,
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    autocomplete: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    choices: Vec<CommandChoice>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    options: Vec<Self>,
}

impl CommandOptionDefinition {
    pub fn new(
        kind: CommandOptionKind,
        name: impl Into<String>,
        description: impl Into<String>,
    ) -> Result<Self, RestError> {
        let (name, description) = validate_labels(name.into(), description.into())?;
        Ok(Self {
            kind,
            name,
            description,
            required: None,
            autocomplete: None,
            choices: Vec::new(),
            options: Vec::new(),
        })
    }

    pub fn required(mut self) -> Result<Self, RestError> {
        if self.is_branch() {
            return Err(RestError::InvalidCommand);
        }
        self.required = Some(true);
        Ok(self)
    }

    pub fn with_choices(mut self, choices: Vec<CommandChoice>) -> Result<Self, RestError> {
        if !self.kind.supports_choices()
            || self.autocomplete == Some(true)
            || choices.len() > MAX_CHOICES
            || !choices
                .iter()
                .all(|choice| self.kind.accepts_choice(choice))
        {
            return Err(RestError::InvalidCommand);
        }
        self.choices = choices;
        Ok(self)
    }

    pub fn autocomplete(mut self) -> Result<Self, RestError> {
        if !self.kind.supports_choices() || !self.choices.is_empty() {
            return Err(RestError::InvalidCommand);
        }
        self.autocomplete = Some(true);
        Ok(self)
    }

    pub fn with_options(mut self, options: Vec<Self>) -> Result<Self, RestError> {
        if !self.is_branch() {
            return Err(RestError::InvalidCommand);
        }
        validate_options(&options, Some(self.kind))?;
        self.options = options;
        Ok(self)
    }

    fn is_branch(&self) -> bool {
        matches!(
            self.kind,
            CommandOptionKind::Subcommand | CommandOptionKind::SubcommandGroup
        )
    }

    fn text_size(&self) -> usize {
        self.name.chars().count()
            + self.description.chars().count()
            + self
                .choices
                .iter()
                .map(CommandChoice::text_size)
                .sum::<usize>()
            + self.options.iter().map(Self::text_size).sum::<usize>()
    }
}

fn validate_labels(name: String, description: String) -> Result<(String, String), RestError> {
    // Discord validates the full Unicode naming grammar on registration.
    if !valid_name(&name) || !(1..=100).contains(&description.chars().count()) {
        return Err(RestError::InvalidCommand);
    }
    Ok((name, description))
}

fn validate_options(
    options: &[CommandOptionDefinition],
    parent: Option<CommandOptionKind>,
) -> Result<(), RestError> {
    if options.len() > MAX_OPTIONS {
        return Err(RestError::InvalidCommand);
    }
    let mut names = HashSet::with_capacity(options.len());
    let mut optional_seen = false;
    let branch_mode = options
        .first()
        .is_some_and(CommandOptionDefinition::is_branch);
    for option in options {
        let valid_child = match parent {
            Some(CommandOptionKind::SubcommandGroup) => {
                option.kind == CommandOptionKind::Subcommand
            }
            Some(CommandOptionKind::Subcommand) => !option.is_branch(),
            None => option.is_branch() == branch_mode,
            _ => false,
        };
        let required = option.required == Some(true);
        if !valid_child
            || !names.insert(option.name.as_str())
            || (required && optional_seen)
            || (option.kind == CommandOptionKind::SubcommandGroup && option.options.is_empty())
        {
            return Err(RestError::InvalidCommand);
        }
        optional_seen |= !required;
    }
    Ok(())
}
