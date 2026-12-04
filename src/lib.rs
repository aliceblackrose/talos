//! Application-first primitives and optional transports for Discord API v10.
#![forbid(unsafe_code)]

mod application;
mod credentials;
mod error;
mod id;

#[cfg(any(feature = "rest", feature = "interactions"))]
pub mod commands;
#[cfg(feature = "gateway")]
pub mod gateway;
#[cfg(feature = "interactions")]
pub mod interactions;
#[cfg(feature = "rest")]
pub mod rest;

pub use application::Application;
pub use credentials::{BotToken, InteractionPublicKey};
pub use error::{Error, Result};
pub use id::{
    ApplicationId, ChannelId, CommandId, GuildId, InteractionId, MessageId, Snowflake, UserId,
};

/// Discord REST API version targeted by Talos.
pub const API_VERSION: u8 = 10;
