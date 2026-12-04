use std::{env, fmt};

/// Errors produced by the application core. Never contains credential input.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    InvalidSnowflake,
    InvalidPublicKey,
    InvalidBotToken,
    MissingEnvironmentVariable(&'static str),
    InvalidEnvironmentEncoding(&'static str),
    ApplicationMismatch {
        expected: crate::ApplicationId,
        actual: crate::ApplicationId,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSnowflake => {
                f.write_str("expected a nonzero unsigned 64-bit decimal snowflake")
            }
            Self::InvalidPublicKey => {
                f.write_str("expected a 32-byte public key encoded as 64 hexadecimal digits")
            }
            Self::InvalidBotToken => f.write_str(
                "expected a nonempty bot token without whitespace or non-ASCII characters",
            ),
            Self::MissingEnvironmentVariable(name) => {
                write!(f, "missing environment variable {name}")
            }
            Self::InvalidEnvironmentEncoding(name) => {
                write!(f, "environment variable {name} is not valid Unicode")
            }
            Self::ApplicationMismatch { expected, actual } => {
                write!(
                    f,
                    "application mismatch: expected {expected}, received {actual}"
                )
            }
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn optional_env(name: &'static str) -> Result<Option<String>> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(Error::InvalidEnvironmentEncoding(name)),
    }
}

pub(crate) fn required_env(name: &'static str) -> Result<String> {
    optional_env(name)?.ok_or(Error::MissingEnvironmentVariable(name))
}
