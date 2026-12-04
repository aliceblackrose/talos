use serde::Deserialize;

use crate::{
    ChannelId, GuildId, MessageId, RoleId,
    rest::{Channel, GuildMember, GuildRole, Message, User},
};

use super::{Dispatch, GatewayError};

/// Typed payloads for commonly used Gateway dispatches.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DispatchData {
    MessageCreate(Message),
    MessageDelete(MessageDeleteEvent),
    ChannelCreate(Channel),
    ChannelUpdate(Channel),
    ChannelDelete(Channel),
    GuildMemberAdd(GuildMemberEvent),
    GuildMemberUpdate(GuildMemberEvent),
    GuildMemberRemove(GuildMemberRemoveEvent),
    GuildRoleCreate(GuildRoleEvent),
    GuildRoleUpdate(GuildRoleEvent),
    GuildRoleDelete(GuildRoleDeleteEvent),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct MessageDeleteEvent {
    pub id: MessageId,
    pub channel_id: ChannelId,
    pub guild_id: Option<GuildId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct GuildMemberEvent {
    pub guild_id: GuildId,
    #[serde(flatten)]
    pub member: GuildMember,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct GuildMemberRemoveEvent {
    pub guild_id: GuildId,
    pub user: User,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct GuildRoleEvent {
    pub guild_id: GuildId,
    pub role: GuildRole,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct GuildRoleDeleteEvent {
    pub guild_id: GuildId,
    pub role_id: RoleId,
}

impl Dispatch {
    /// Decodes known events. Unrecognized event types remain available in `data`.
    pub fn typed(&self) -> Result<Option<DispatchData>, GatewayError> {
        let event = match self.name.as_str() {
            "MESSAGE_CREATE" => DispatchData::MessageCreate(self.decode()?),
            "MESSAGE_DELETE" => DispatchData::MessageDelete(self.decode()?),
            "CHANNEL_CREATE" => DispatchData::ChannelCreate(self.decode()?),
            "CHANNEL_UPDATE" => DispatchData::ChannelUpdate(self.decode()?),
            "CHANNEL_DELETE" => DispatchData::ChannelDelete(self.decode()?),
            "GUILD_MEMBER_ADD" => DispatchData::GuildMemberAdd(self.decode()?),
            "GUILD_MEMBER_UPDATE" => DispatchData::GuildMemberUpdate(self.decode()?),
            "GUILD_MEMBER_REMOVE" => DispatchData::GuildMemberRemove(self.decode()?),
            "GUILD_ROLE_CREATE" => DispatchData::GuildRoleCreate(self.decode()?),
            "GUILD_ROLE_UPDATE" => DispatchData::GuildRoleUpdate(self.decode()?),
            "GUILD_ROLE_DELETE" => DispatchData::GuildRoleDelete(self.decode()?),
            _ => return Ok(None),
        };
        Ok(Some(event))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn typed_dispatches_preserve_scope_and_leave_new_events_available_as_json() {
        let mut event = Dispatch {
            name: "GUILD_MEMBER_UPDATE".into(),
            sequence: 2,
            data: json!({"guild_id":"20","user":{"id":"71","username":"fixture"},"roles":["44"],"nick":"Fixture"}),
        };
        let Some(DispatchData::GuildMemberUpdate(member)) = event.typed().unwrap() else {
            panic!("expected a member update");
        };
        assert_eq!(member.guild_id.get(), 20);
        assert_eq!(member.member.user.id.get(), 71);
        assert_eq!(member.member.roles[0].get(), 44);

        event.name = "GUILD_ROLE_DELETE".into();
        event.data = json!({"guild_id":"20","role_id":"44"});
        let Some(DispatchData::GuildRoleDelete(role)) = event.typed().unwrap() else {
            panic!("expected a role deletion");
        };
        assert_eq!(role.role_id.get(), 44);
        event.data = json!({"role_id":"44"});
        assert_eq!(event.typed(), Err(GatewayError::InvalidPayload));
        event.name = "FUTURE_EVENT".into();
        assert_eq!(event.typed(), Ok(None));
        assert_eq!(event.data["role_id"], "44");
    }
}
