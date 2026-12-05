//! Value types shared by command registration and autocomplete.

use std::fmt;

use serde::{Serialize, Serializer};
use serde_json::Number;

pub(crate) const MAX_CHOICES: usize = 25;
pub(crate) const MAX_INTEGER: i64 = (1_i64 << 53) - 1;
pub(crate) const MAX_NUMBER: f64 = (1_u64 << 53) as f64;

/// Selects a user or message in Discord's context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ContextCommandKind {
    User = 2,
    Message = 3,
}

impl Serialize for ContextCommandKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

pub(crate) fn valid_context_name(name: &str) -> bool {
    (1..=32).contains(&name.chars().count())
        && !name.trim().is_empty()
        && !name.chars().any(char::is_control)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CommandOptionKind {
    Subcommand = 1,
    SubcommandGroup = 2,
    String = 3,
    Integer = 4,
    Boolean = 5,
    User = 6,
    Channel = 7,
    Role = 8,
    Mentionable = 9,
    Number = 10,
    Attachment = 11,
}

impl CommandOptionKind {
    pub(crate) fn accepts_choice(self, choice: &CommandChoice) -> bool {
        match &choice.value {
            ChoiceValue::Text(_) => self == Self::String,
            ChoiceValue::Number(number) => {
                self == Self::Number || (self == Self::Integer && number.is_i64())
            }
        }
    }

    #[cfg(feature = "rest")]
    pub(crate) const fn supports_choices(self) -> bool {
        matches!(self, Self::String | Self::Integer | Self::Number)
    }
}

impl Serialize for CommandOptionKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidChoice;

impl fmt::Display for InvalidChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid Discord command choice name or value")
    }
}

impl std::error::Error for InvalidChoice {}

/// A validated static choice or autocomplete suggestion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandChoice {
    name: String,
    value: ChoiceValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
enum ChoiceValue {
    Text(String),
    Number(Number),
}

impl CommandChoice {
    pub fn text(name: impl Into<String>, value: impl Into<String>) -> Result<Self, InvalidChoice> {
        let value = value.into();
        if value.chars().count() > 100 {
            return Err(InvalidChoice);
        }
        Self::new(name, ChoiceValue::Text(value))
    }

    pub fn integer(name: impl Into<String>, value: i64) -> Result<Self, InvalidChoice> {
        if !(-MAX_INTEGER..=MAX_INTEGER).contains(&value) {
            return Err(InvalidChoice);
        }
        Self::new(name, ChoiceValue::Number(value.into()))
    }

    pub fn number(name: impl Into<String>, value: f64) -> Result<Self, InvalidChoice> {
        if !(-MAX_NUMBER..=MAX_NUMBER).contains(&value) {
            return Err(InvalidChoice);
        }
        let value = Number::from_f64(value).ok_or(InvalidChoice)?;
        Self::new(name, ChoiceValue::Number(value))
    }

    fn new(name: impl Into<String>, value: ChoiceValue) -> Result<Self, InvalidChoice> {
        let name = name.into();
        if !(1..=100).contains(&name.chars().count()) {
            return Err(InvalidChoice);
        }
        Ok(Self { name, value })
    }

    #[cfg(feature = "rest")]
    pub(crate) fn text_size(&self) -> usize {
        self.name.chars().count()
            + match &self.value {
                ChoiceValue::Text(value) => value.chars().count(),
                ChoiceValue::Number(value) => value.to_string().len(),
            }
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.chars().count())
        && name.chars().all(|character| {
            if character.is_ascii() {
                character.is_ascii_lowercase()
                    || character.is_ascii_digit()
                    || matches!(character, '-' | '_')
            } else {
                !character.is_whitespace()
                    && !character.is_control()
                    && character.to_lowercase().eq(std::iter::once(character))
            }
        })
}
