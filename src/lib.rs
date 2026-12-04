//! Transport-independent primitives for Discord applications.
#![forbid(unsafe_code)]

mod application;
mod credentials;
mod error;
mod id;

pub use application::Application;
pub use credentials::{BotToken, InteractionPublicKey};
pub use error::{Error, Result};
pub use id::{
    ApplicationId, ChannelId, CommandId, GuildId, InteractionId, MessageId, Snowflake, UserId,
};

/// Discord REST API version targeted by Talos.
pub const API_VERSION: u8 = 10;
