use std::{
    fmt,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{ApplicationId, InteractionId};

use super::super::{Interaction, InteractionError, WireInteraction};

const TOKEN_LIFETIME: Duration = Duration::from_secs(15 * 60);

/// An opaque credential obtained from a signed interaction. Its lifetime
/// never starts later than the interaction ID or signed timestamp.
pub struct InteractionToken {
    application: ApplicationId,
    interaction: InteractionId,
    secret: String,
    deadline: Instant,
}

impl fmt::Debug for InteractionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InteractionToken")
            .field("application", &self.application)
            .field("interaction", &self.interaction)
            .finish_non_exhaustive()
    }
}

impl InteractionToken {
    pub const fn application_id(&self) -> ApplicationId {
        self.application
    }

    pub const fn interaction_id(&self) -> InteractionId {
        self.interaction
    }

    pub fn expires_in(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub(crate) fn secret(&self) -> &str {
        &self.secret
    }

    pub(in crate::interactions) fn from_delivery(
        payload: &WireInteraction<'_>,
        signed_at: Duration,
        now: SystemTime,
    ) -> Result<Self, InteractionError> {
        let interaction = payload.id.ok_or(InteractionError::InvalidPayload)?;
        let raw = payload.token.ok_or(InteractionError::InvalidPayload)?;
        let secret: String =
            serde_json::from_str(raw.get()).map_err(|_| InteractionError::InvalidPayload)?;
        // Discord puts the credential in one URL path segment. Reject anything
        // that could be interpreted as a delimiter or percent-encoded input.
        if secret.is_empty()
            || secret.len() > 4096
            || secret == "."
            || secret == ".."
            || !secret
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.~=+".contains(&byte))
        {
            return Err(InteractionError::InvalidPayload);
        }
        let now = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| InteractionError::InvalidClock)?;
        let created = Duration::from_millis(interaction.snowflake().timestamp_ms());
        let age = now.saturating_sub(created.min(signed_at));
        let remaining = TOKEN_LIFETIME
            .checked_sub(age)
            .filter(|remaining| !remaining.is_zero())
            .ok_or(InteractionError::ExpiredToken)?;
        Ok(Self {
            application: payload.application_id,
            interaction,
            secret,
            deadline: Instant::now() + remaining,
        })
    }
}

/// Verified interaction data and its optional webhook credential.
#[derive(Debug)]
pub struct VerifiedInteraction {
    pub interaction: Interaction,
    pub token: Option<InteractionToken>,
}
