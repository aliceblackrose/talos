use crate::{
    ApplicationId, Error, InteractionPublicKey, Result,
    error::{optional_env, required_env},
};

/// Configured identity of a Discord application.
///
/// Construction does not contact Discord or require a bot token, HTTP server,
/// or Gateway. The optional public key is raw key material, not proof of
/// cryptographic verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Application {
    id: ApplicationId,
    interaction_public_key: Option<InteractionPublicKey>,
}

impl Application {
    pub const fn new(id: ApplicationId) -> Self {
        Self {
            id,
            interaction_public_key: None,
        }
    }

    pub const fn with_interaction_public_key(mut self, key: InteractionPublicKey) -> Self {
        self.interaction_public_key = Some(key);
        self
    }

    /// Reads DISCORD_APPLICATION_ID and optionally DISCORD_PUBLIC_KEY.
    ///
    /// Missing optional keys are allowed; malformed supplied keys are not.
    /// Bot tokens are loaded separately by callers that need them.
    pub fn from_env() -> Result<Self> {
        let id = required_env("DISCORD_APPLICATION_ID")?.parse()?;
        let key = optional_env("DISCORD_PUBLIC_KEY")?
            .map(|value| value.parse())
            .transpose()?;

        Ok(Self {
            id,
            interaction_public_key: key,
        })
    }

    pub const fn id(&self) -> ApplicationId {
        self.id
    }

    pub const fn interaction_public_key(&self) -> Option<&InteractionPublicKey> {
        self.interaction_public_key.as_ref()
    }

    /// Checks the claimed application identity after transport authentication.
    ///
    /// Matching an ID is not authentication.
    ///
    /// ```compile_fail
    /// use talos::{Application, UserId};
    /// let user = UserId::new(42).unwrap();
    /// let _ = Application::new(user);
    /// ```
    pub fn ensure_identity(&self, actual: ApplicationId) -> Result<()> {
        if self.id != actual {
            return Err(Error::ApplicationMismatch {
                expected: self.id,
                actual,
            });
        }
        Ok(())
    }
}
