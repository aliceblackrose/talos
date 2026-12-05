use serde::{Deserialize, Serialize};
use ureq::http::Method;

use super::{RestClient, RestError, Route, User, check_identity, decode_body, expect_no_content};
use crate::{GuildId, RoleId, UserId};

/// Discord role permissions, represented as a decimal bitfield string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Permissions(String);

impl TryFrom<String> for Permissions {
    type Error = RestError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() || value.len() > 128 || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(RestError::InvalidGuildChange);
        }
        let digits = value.trim_start_matches('0');
        Ok(Self(if digits.is_empty() {
            "0".to_owned()
        } else {
            digits.to_owned()
        }))
    }
}

impl Permissions {
    pub fn from_bits(bits: u64) -> Self {
        Self(bits.to_string())
    }

    pub fn as_decimal(&self) -> &str {
        &self.0
    }

    pub fn as_u64(&self) -> Option<u64> {
        self.0.parse().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct GuildMember {
    pub user: User,
    pub nick: Option<String>,
    pub roles: Vec<RoleId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct GuildRole {
    pub id: RoleId,
    pub name: String,
    pub permissions: Permissions,
    pub position: u32,
    pub managed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoleDraft {
    name: String,
    permissions: Permissions,
}

impl RoleDraft {
    pub fn new(name: impl Into<String>, permissions: Permissions) -> Result<Self, RestError> {
        let name = name.into();
        if !(1..=100).contains(&name.chars().count()) {
            return Err(RestError::InvalidGuildChange);
        }
        Ok(Self { name, permissions })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberPage {
    limit: u16,
    after: Option<UserId>,
}

impl MemberPage {
    pub fn new(limit: u16) -> Result<Self, RestError> {
        if !(1..=1000).contains(&limit) {
            return Err(RestError::InvalidGuildChange);
        }
        Ok(Self { limit, after: None })
    }

    pub const fn after(mut self, user: UserId) -> Self {
        self.after = Some(user);
        self
    }
}

#[derive(Clone, Copy)]
pub(super) enum GuildOperation {
    ListMembers(MemberPage),
    GetMember(UserId),
    SetNickname(UserId),
    GrantRole(UserId, RoleId),
    RevokeRole(UserId, RoleId),
    ListRoles,
    CreateRole,
    EditRole(RoleId),
    DeleteRole(RoleId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum GuildRoute {
    ListMembers,
    GetMember,
    SetNickname,
    GrantRole,
    RevokeRole,
    ListRoles,
    CreateRole,
    EditRole,
    DeleteRole,
}

impl GuildOperation {
    pub(super) fn route(self) -> GuildRoute {
        match self {
            Self::ListMembers(_) => GuildRoute::ListMembers,
            Self::GetMember(_) => GuildRoute::GetMember,
            Self::SetNickname(_) => GuildRoute::SetNickname,
            Self::GrantRole(_, _) => GuildRoute::GrantRole,
            Self::RevokeRole(_, _) => GuildRoute::RevokeRole,
            Self::ListRoles => GuildRoute::ListRoles,
            Self::CreateRole => GuildRoute::CreateRole,
            Self::EditRole(_) => GuildRoute::EditRole,
            Self::DeleteRole(_) => GuildRoute::DeleteRole,
        }
    }

    pub(super) fn method(self) -> Method {
        match self {
            Self::SetNickname(_) | Self::EditRole(_) => Method::PATCH,
            Self::GrantRole(_, _) => Method::PUT,
            Self::RevokeRole(_, _) | Self::DeleteRole(_) => Method::DELETE,
            Self::CreateRole => Method::POST,
            _ => Method::GET,
        }
    }

    pub(super) fn path(self, guild: GuildId) -> String {
        match self {
            Self::ListMembers(page) => {
                let route = format!("/guilds/{guild}/members?limit={}", page.limit);
                match page.after {
                    Some(user) => format!("{route}&after={user}"),
                    None => route,
                }
            }
            Self::GetMember(user) | Self::SetNickname(user) => {
                format!("/guilds/{guild}/members/{user}")
            }
            Self::GrantRole(user, role) | Self::RevokeRole(user, role) => {
                format!("/guilds/{guild}/members/{user}/roles/{role}")
            }
            Self::ListRoles | Self::CreateRole => format!("/guilds/{guild}/roles"),
            Self::EditRole(role) | Self::DeleteRole(role) => {
                format!("/guilds/{guild}/roles/{role}")
            }
        }
    }
}

impl RestClient {
    /// Lists guild members. Discord requires the GUILD_MEMBERS privileged intent.
    pub fn guild_members(
        &self,
        guild: GuildId,
        page: MemberPage,
    ) -> Result<Vec<GuildMember>, RestError> {
        self.get(Route::GuildResource(
            guild,
            GuildOperation::ListMembers(page),
        ))
    }

    pub fn guild_member(&self, guild: GuildId, user: UserId) -> Result<GuildMember, RestError> {
        let member: GuildMember =
            self.get(Route::GuildResource(guild, GuildOperation::GetMember(user)))?;
        check_identity(member.user.id == user)?;
        Ok(member)
    }

    /// Sets the member's nickname. Pass `None` to clear it.
    pub fn set_member_nickname(
        &self,
        guild: GuildId,
        user: UserId,
        nickname: Option<&str>,
    ) -> Result<GuildMember, RestError> {
        if nickname.is_some_and(|value| !(1..=32).contains(&value.chars().count())) {
            return Err(RestError::InvalidGuildChange);
        }
        #[derive(Serialize)]
        struct Nickname<'a> {
            nick: Option<&'a str>,
        }
        let body = serde_json::to_vec(&Nickname { nick: nickname })
            .map_err(|_| RestError::InvalidGuildChange)?;
        let member: GuildMember = self.execute(
            Route::GuildResource(guild, GuildOperation::SetNickname(user)),
            Some(body),
            |response| decode_body(response.body_mut()),
        )?;
        check_identity(member.user.id == user)?;
        Ok(member)
    }

    pub fn grant_member_role(
        &self,
        guild: GuildId,
        user: UserId,
        role: RoleId,
    ) -> Result<(), RestError> {
        self.execute(
            Route::GuildResource(guild, GuildOperation::GrantRole(user, role)),
            None,
            expect_no_content,
        )
    }

    pub fn revoke_member_role(
        &self,
        guild: GuildId,
        user: UserId,
        role: RoleId,
    ) -> Result<(), RestError> {
        self.execute(
            Route::GuildResource(guild, GuildOperation::RevokeRole(user, role)),
            None,
            expect_no_content,
        )
    }

    pub fn guild_roles(&self, guild: GuildId) -> Result<Vec<GuildRole>, RestError> {
        self.get(Route::GuildResource(guild, GuildOperation::ListRoles))
    }

    pub fn create_guild_role(
        &self,
        guild: GuildId,
        draft: &RoleDraft,
    ) -> Result<GuildRole, RestError> {
        self.write_role(guild, GuildOperation::CreateRole, draft)
    }

    /// Replaces the selected role's name and permission bitfield.
    pub fn edit_guild_role(
        &self,
        guild: GuildId,
        role: RoleId,
        draft: &RoleDraft,
    ) -> Result<GuildRole, RestError> {
        let result = self.write_role(guild, GuildOperation::EditRole(role), draft)?;
        check_identity(result.id == role)?;
        Ok(result)
    }

    pub fn delete_guild_role(&self, guild: GuildId, role: RoleId) -> Result<(), RestError> {
        self.execute(
            Route::GuildResource(guild, GuildOperation::DeleteRole(role)),
            None,
            expect_no_content,
        )
    }

    fn write_role(
        &self,
        guild: GuildId,
        operation: GuildOperation,
        draft: &RoleDraft,
    ) -> Result<GuildRole, RestError> {
        let body = serde_json::to_vec(draft).map_err(|_| RestError::InvalidGuildChange)?;
        self.execute(
            Route::GuildResource(guild, operation),
            Some(body),
            |response| decode_body(response.body_mut()),
        )
    }
}
