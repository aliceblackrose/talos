/// Visibility of the original message created by a deferred reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferredVisibility {
    Public,
    Ephemeral,
}

#[cfg(feature = "interaction-webhooks")]
mod credential;
#[cfg(feature = "interaction-webhooks")]
pub use credential::{InteractionToken, VerifiedInteraction};
