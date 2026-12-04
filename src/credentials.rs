use std::{fmt, str::FromStr};

use crate::{Error, Result, error::required_env};

/// An opaque bot authentication credential.
///
/// This type deliberately does not implement Display or Serde serialization.
/// It checks transport-safe syntax, not validity against Discord. Exposing the
/// token for an authorization header is an explicit operation.
pub struct BotToken(String);

impl BotToken {
    pub fn new(value: String) -> Result<Self> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(Error::InvalidBotToken);
        }
        Ok(Self(value))
    }

    pub fn from_env() -> Result<Self> {
        Self::new(required_env("DISCORD_BOT_TOKEN")?)
    }

    /// Returns the secret for authentication. Never log or serialize it.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for BotToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BotToken([REDACTED])")
    }
}

/// Raw 32-byte interaction verification public key.
///
/// Parsing checks the hexadecimal encoding only. Cryptographic key and
/// signature validation belong to the HTTP interaction transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InteractionPublicKey([u8; 32]);

impl InteractionPublicKey {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl FromStr for InteractionPublicKey {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self> {
        let bytes = value.as_bytes();
        if bytes.len() != 64 {
            return Err(Error::InvalidPublicKey);
        }

        let mut key = [0; 32];
        for (output, pair) in key.iter_mut().zip(bytes.chunks_exact(2)) {
            let high = hex_digit(pair[0]).ok_or(Error::InvalidPublicKey)?;
            let low = hex_digit(pair[1]).ok_or(Error::InvalidPublicKey)?;
            *output = (high << 4) | low;
        }
        Ok(Self(key))
    }
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
