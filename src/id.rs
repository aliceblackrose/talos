use std::{fmt, num::NonZeroU64, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::{Error, Result};

const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;

/// Nonzero Discord resource identifier, stored without precision loss.
///
/// Zero-valued pagination cursors are not resource identifiers. JSON output is
/// always a decimal string; input also accepts unsigned JSON integers for
/// Discord's documented integer-ID compatibility cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Snowflake(NonZeroU64);

impl Snowflake {
    pub const fn new(value: u64) -> Result<Self> {
        match NonZeroU64::new(value) {
            Some(value) => Ok(Self(value)),
            None => Err(Error::InvalidSnowflake),
        }
    }

    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// Creation timestamp in milliseconds since the Unix epoch.
    pub const fn timestamp_ms(self) -> u64 {
        (self.get() >> 22) + DISCORD_EPOCH_MS
    }
}

impl fmt::Display for Snowflake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for Snowflake {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        // The integer parser already validates the remaining bytes. Check the
        // first byte separately because it accepts a leading plus sign.
        if !value.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            return Err(Error::InvalidSnowflake);
        }
        Self::new(value.parse().map_err(|_| Error::InvalidSnowflake)?)
    }
}

impl TryFrom<u64> for Snowflake {
    type Error = Error;

    fn try_from(value: u64) -> Result<Self> {
        Self::new(value)
    }
}

impl Serialize for Snowflake {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Snowflake {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct SnowflakeVisitor;

        impl de::Visitor<'_> for SnowflakeVisitor {
            type Value = Snowflake;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a nonzero unsigned 64-bit decimal string or integer")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<Self::Value, E> {
                value.parse().map_err(E::custom)
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> std::result::Result<Self::Value, E> {
                Snowflake::new(value).map_err(E::custom)
            }
        }

        deserializer.deserialize_any(SnowflakeVisitor)
    }
}

// Keep resource kinds distinct while sharing the same validated wire representation.
macro_rules! resource_ids {
    ($($(#[$meta:meta])* $name:ident),+ $(,)?) => {$(
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Snowflake);

        impl $name {
            pub const fn new(value: u64) -> Result<Self> {
                match Snowflake::new(value) {
                    Ok(id) => Ok(Self(id)),
                    Err(error) => Err(error),
                }
            }

            pub const fn snowflake(self) -> Snowflake {
                self.0
            }

            pub const fn get(self) -> u64 {
                self.0.get()
            }
        }

        impl FromStr for $name {
            type Err = Error;

            fn from_str(value: &str) -> Result<Self> {
                value.parse().map(Self)
            }
        }

        impl TryFrom<u64> for $name {
            type Error = Error;

            fn try_from(value: u64) -> Result<Self> {
                Self::new(value)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    )+};
}

resource_ids!(
    /// Discord application ID, distinct from user and guild IDs.
    ApplicationId,
    /// Discord attachment ID.
    AttachmentId,
    /// Discord channel ID.
    ChannelId,
    /// Discord application command ID.
    CommandId,
    /// Discord guild ID.
    GuildId,
    /// Discord interaction ID.
    InteractionId,
    /// Discord message ID.
    MessageId,
    /// Discord role ID.
    RoleId,
    /// Discord user ID.
    UserId,
);
