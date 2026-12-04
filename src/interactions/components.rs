use std::{collections::HashSet, fmt};

use serde::{Deserialize, Serialize, Serializer};

use crate::{GuildId, InteractionId, MessageId, Snowflake, UserId};

use super::InteractionError;

const MAX_ROWS: usize = 5;
const MAX_BUTTONS: usize = 5;
const MAX_SELECT_VALUES: usize = 25;
const MAX_INPUT_LENGTH: usize = 4000;

/// An application-defined ID used to route a Discord component or modal.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct CustomId(String);

impl CustomId {
    pub fn new(value: impl Into<String>) -> Result<Self, InteractionError> {
        let value = value.into();
        if !(1..=100).contains(&value.chars().count()) {
            return Err(InteractionError::InvalidComponent);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn from_payload(value: String) -> Result<Self, InteractionError> {
        Self::new(value).map_err(|_| InteractionError::InvalidPayload)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ButtonStyle {
    Primary = 1,
    Secondary = 2,
    Success = 3,
    Danger = 4,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Button {
    #[serde(rename = "type")]
    kind: u8,
    style: u8,
    custom_id: CustomId,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    disabled: Option<bool>,
}

impl Button {
    pub fn new(
        id: CustomId,
        label: impl Into<String>,
        style: ButtonStyle,
    ) -> Result<Self, InteractionError> {
        let label = label.into();
        if !(1..=80).contains(&label.chars().count()) {
            return Err(InteractionError::InvalidComponent);
        }
        Ok(Self {
            kind: 2,
            style: style as u8,
            custom_id: id,
            label,
            disabled: None,
        })
    }

    pub fn disabled(mut self) -> Self {
        self.disabled = Some(true);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectOption {
    label: String,
    value: String,
}

impl SelectOption {
    pub fn new(
        label: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, InteractionError> {
        let (label, value) = (label.into(), value.into());
        if !(1..=100).contains(&label.chars().count())
            || !(1..=100).contains(&value.chars().count())
        {
            return Err(InteractionError::InvalidComponent);
        }
        Ok(Self { label, value })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EntitySelectKind {
    User = 5,
    Role = 6,
    Mentionable = 7,
    Channel = 8,
}

impl EntitySelectKind {
    fn from_type(kind: u8) -> Result<Self, InteractionError> {
        match kind {
            5 => Ok(Self::User),
            6 => Ok(Self::Role),
            7 => Ok(Self::Mentionable),
            8 => Ok(Self::Channel),
            _ => Err(InteractionError::UnsupportedInteraction),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectMenu {
    #[serde(rename = "type")]
    kind: u8,
    custom_id: CustomId,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    options: Vec<SelectOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_values: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_values: Option<u8>,
}

impl SelectMenu {
    pub fn strings(id: CustomId, options: Vec<SelectOption>) -> Result<Self, InteractionError> {
        if !(1..=MAX_SELECT_VALUES).contains(&options.len())
            || !unique(options.iter().map(|option| option.value.as_str()))
        {
            return Err(InteractionError::InvalidComponent);
        }
        Ok(Self::new(3, id, options))
    }

    pub fn entities(id: CustomId, kind: EntitySelectKind) -> Self {
        Self::new(kind as u8, id, Vec::new())
    }

    pub fn selection_range(mut self, min: u8, max: u8) -> Result<Self, InteractionError> {
        let limit = if self.kind == 3 {
            self.options.len()
        } else {
            MAX_SELECT_VALUES
        };
        if max == 0 || min > max || usize::from(max) > limit {
            return Err(InteractionError::InvalidComponent);
        }
        self.min_values = Some(min);
        self.max_values = Some(max);
        Ok(self)
    }

    fn new(kind: u8, custom_id: CustomId, options: Vec<SelectOption>) -> Self {
        Self {
            kind,
            custom_id,
            options,
            min_values: None,
            max_values: None,
        }
    }
}

/// A message action row containing up to five buttons or one select menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRow(RowComponents);

#[derive(Debug, Clone, PartialEq, Eq)]
enum RowComponents {
    Buttons(Vec<Button>),
    Select(SelectMenu),
}

impl ActionRow {
    pub fn buttons(buttons: Vec<Button>) -> Result<Self, InteractionError> {
        if !(1..=MAX_BUTTONS).contains(&buttons.len())
            || !unique(buttons.iter().map(|button| button.custom_id.as_str()))
        {
            return Err(InteractionError::InvalidComponent);
        }
        Ok(Self(RowComponents::Buttons(buttons)))
    }

    pub fn select(select: SelectMenu) -> Self {
        Self(RowComponents::Select(select))
    }
}

impl Serialize for ActionRow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Row<'a, T> {
            #[serde(rename = "type")]
            kind: u8,
            components: &'a [T],
        }
        match &self.0 {
            RowComponents::Buttons(buttons) => Row {
                kind: 1,
                components: buttons,
            }
            .serialize(serializer),
            RowComponents::Select(select) => Row {
                kind: 1,
                components: std::slice::from_ref(select),
            }
            .serialize(serializer),
        }
    }
}

pub(super) fn validate_rows(rows: &[ActionRow]) -> Result<(), InteractionError> {
    if rows.len() > MAX_ROWS {
        return Err(InteractionError::InvalidComponent);
    }
    let mut ids = HashSet::new();
    for row in rows {
        let valid = match &row.0 {
            RowComponents::Buttons(buttons) => {
                buttons.iter().all(|button| ids.insert(&button.custom_id))
            }
            RowComponents::Select(select) => ids.insert(&select.custom_id),
        };
        if !valid {
            return Err(InteractionError::InvalidComponent);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TextInputStyle {
    Short = 1,
    Paragraph = 2,
}

/// A Discord Label wrapping a text input in a modal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModalField {
    #[serde(rename = "type")]
    kind: u8,
    label: String,
    component: TextInput,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct TextInput {
    #[serde(rename = "type")]
    kind: u8,
    custom_id: CustomId,
    style: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    required: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_length: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_length: Option<u16>,
}

impl ModalField {
    pub fn text(
        id: CustomId,
        label: impl Into<String>,
        style: TextInputStyle,
    ) -> Result<Self, InteractionError> {
        let label = label.into();
        if !(1..=45).contains(&label.chars().count()) {
            return Err(InteractionError::InvalidComponent);
        }
        Ok(Self {
            kind: 18,
            label,
            component: TextInput {
                kind: 4,
                custom_id: id,
                style: style as u8,
                required: None,
                min_length: None,
                max_length: None,
            },
        })
    }

    pub fn length_range(mut self, min: u16, max: u16) -> Result<Self, InteractionError> {
        if max == 0 || min > max || usize::from(max) > MAX_INPUT_LENGTH {
            return Err(InteractionError::InvalidComponent);
        }
        self.component.min_length = Some(min);
        self.component.max_length = Some(max);
        Ok(self)
    }

    pub fn optional(mut self) -> Self {
        self.component.required = Some(false);
        self
    }
}

/// An initial callback that opens a text-input modal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Modal {
    custom_id: CustomId,
    title: String,
    components: Vec<ModalField>,
}

impl Modal {
    pub fn new(
        id: CustomId,
        title: impl Into<String>,
        fields: Vec<ModalField>,
    ) -> Result<Self, InteractionError> {
        let title = title.into();
        if !(1..=45).contains(&title.chars().count())
            || !(1..=MAX_ROWS).contains(&fields.len())
            || !unique(
                fields
                    .iter()
                    .map(|field| field.component.custom_id.as_str()),
            )
        {
            return Err(InteractionError::InvalidComponent);
        }
        Ok(Self {
            custom_id: id,
            title,
            components: fields,
        })
    }
}

fn unique<'a>(values: impl IntoIterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    values.into_iter().all(|value| seen.insert(value))
}

/// The IDs Discord provided for the verified request's actor and source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct InteractionContext {
    pub interaction_id: InteractionId,
    pub user_id: UserId,
    pub guild_id: Option<GuildId>,
    pub message_id: Option<MessageId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ComponentAction {
    Button,
    StringSelect(Vec<String>),
    EntitySelect {
        kind: EntitySelectKind,
        values: Vec<Snowflake>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComponentInteraction {
    pub context: InteractionContext,
    pub custom_id: CustomId,
    pub action: ComponentAction,
}

impl ComponentInteraction {
    pub(super) fn from_payload(
        context: InteractionContext,
        raw_data: &str,
    ) -> Result<Self, InteractionError> {
        #[derive(Deserialize)]
        struct Data {
            custom_id: String,
            component_type: u8,
            values: Option<Vec<String>>,
        }

        let data: Data =
            serde_json::from_str(raw_data).map_err(|_| InteractionError::InvalidPayload)?;
        if context.message_id.is_none() {
            return Err(InteractionError::InvalidPayload);
        }
        let custom_id = CustomId::from_payload(data.custom_id)?;
        let action = if data.component_type == 2 {
            if data.values.is_some() {
                return Err(InteractionError::InvalidPayload);
            }
            ComponentAction::Button
        } else {
            let values = data.values.ok_or(InteractionError::InvalidPayload)?;
            if values.len() > MAX_SELECT_VALUES || !unique(values.iter().map(String::as_str)) {
                return Err(InteractionError::InvalidPayload);
            }
            if data.component_type == 3 {
                if values
                    .iter()
                    .any(|value| !(1..=100).contains(&value.chars().count()))
                {
                    return Err(InteractionError::InvalidPayload);
                }
                ComponentAction::StringSelect(values)
            } else {
                let kind = EntitySelectKind::from_type(data.component_type)?;
                let values = values
                    .iter()
                    .map(|value| value.parse())
                    .collect::<crate::Result<Vec<_>>>()
                    .map_err(|_| InteractionError::InvalidPayload)?;
                let mut seen = HashSet::new();
                if !values.iter().all(|value| seen.insert(*value)) {
                    return Err(InteractionError::InvalidPayload);
                }
                ComponentAction::EntitySelect { kind, values }
            }
        };
        Ok(Self {
            context,
            custom_id,
            action,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ModalSubmission {
    pub context: InteractionContext,
    pub custom_id: CustomId,
    pub fields: Vec<SubmittedText>,
}

impl ModalSubmission {
    pub fn text(&self, id: &CustomId) -> Option<&str> {
        self.fields
            .iter()
            .find(|field| &field.custom_id == id)?
            .value
            .as_deref()
    }

    pub(super) fn from_payload(
        context: InteractionContext,
        raw_data: &str,
    ) -> Result<Self, InteractionError> {
        #[derive(Deserialize)]
        struct Data {
            custom_id: String,
            components: Vec<Container>,
        }

        #[derive(Deserialize)]
        struct Container {
            #[serde(rename = "type")]
            kind: u8,
            component: Option<Input>,
            components: Option<[Input; 1]>,
        }

        #[derive(Deserialize)]
        struct Input {
            #[serde(rename = "type")]
            kind: u8,
            custom_id: String,
            value: Option<String>,
        }

        let data: Data =
            serde_json::from_str(raw_data).map_err(|_| InteractionError::InvalidPayload)?;
        if !(1..=MAX_ROWS).contains(&data.components.len()) {
            return Err(InteractionError::InvalidPayload);
        }
        let mut fields = Vec::with_capacity(data.components.len());
        for row in data.components {
            let input = match row {
                Container {
                    kind: 18,
                    component: Some(input),
                    components: None,
                } => input,
                Container {
                    kind: 1,
                    component: None,
                    components: Some([input]),
                } => input,
                _ => return Err(InteractionError::InvalidPayload),
            };
            if input.kind != 4
                || input
                    .value
                    .as_ref()
                    .is_some_and(|value| value.chars().count() > MAX_INPUT_LENGTH)
            {
                return Err(InteractionError::InvalidPayload);
            }
            fields.push(SubmittedText {
                custom_id: CustomId::from_payload(input.custom_id)?,
                value: input.value,
            });
        }
        if !unique(fields.iter().map(|field| field.custom_id.as_str())) {
            return Err(InteractionError::InvalidPayload);
        }
        Ok(Self {
            context,
            custom_id: CustomId::from_payload(data.custom_id)?,
            fields,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubmittedText {
    pub custom_id: CustomId,
    pub value: Option<String>,
}

impl fmt::Debug for SubmittedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubmittedText")
            .field("custom_id", &self.custom_id)
            .finish_non_exhaustive()
    }
}
