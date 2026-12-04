//! Discord application installation links and command availability settings.

use serde::{Serialize, Serializer};

use crate::Application;

pub(crate) const AUTHORIZE_URL: &str = "https://discord.com/oauth2/authorize";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum InstallationContext {
    Guild = 0,
    User = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum InteractionSurface {
    Guild = 0,
    BotDm = 1,
    PrivateChannel = 2,
}

impl Serialize for InstallationContext {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

impl Serialize for InteractionSurface {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

/// Scopes and permissions for a custom Discord installation link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installation {
    GuildCommands,
    GuildBot { permissions: u64 },
    UserCommands,
}

impl Installation {
    /// Returns a Discord link for the configured application. The corresponding
    /// installation context must be enabled in the Discord Developer Portal.
    pub fn url(self, application: &Application) -> String {
        let id = application.id();
        let (context, scopes) = match self {
            Self::GuildCommands => (InstallationContext::Guild, "applications.commands"),
            Self::GuildBot { .. } => (InstallationContext::Guild, "applications.commands%20bot"),
            Self::UserCommands => (InstallationContext::User, "applications.commands"),
        };
        let mut url = format!(
            "{AUTHORIZE_URL}?client_id={id}&integration_type={}&scope={scopes}",
            context as u8,
        );
        if let Self::GuildBot { permissions } = self {
            url.push_str("&permissions=");
            url.push_str(&permissions.to_string());
        }
        url
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ApplicationId;

    #[test]
    fn install_links_limit_scopes_to_the_selected_context() {
        let app = Application::new(ApplicationId::new(42).unwrap());
        assert_eq!(
            Installation::GuildCommands.url(&app),
            "https://discord.com/oauth2/authorize?client_id=42&integration_type=0&scope=applications.commands"
        );
        assert_eq!(
            Installation::GuildBot { permissions: 2048 }.url(&app),
            "https://discord.com/oauth2/authorize?client_id=42&integration_type=0&scope=applications.commands%20bot&permissions=2048"
        );
        assert_eq!(
            Installation::UserCommands.url(&app),
            "https://discord.com/oauth2/authorize?client_id=42&integration_type=1&scope=applications.commands"
        );
    }
}
