use serde::Serialize;

use super::{
    Message, RestClient, RestError, Route, check_identity, decode_body, expect_no_content,
};
use crate::{ChannelId, MessageId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageCursor {
    Before(MessageId),
    After(MessageId),
    Around(MessageId),
}

/// A channel message page request with a limit from 1 to 100 and an optional cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessagePage {
    limit: u8,
    cursor: Option<MessageCursor>,
}

impl MessagePage {
    pub fn new(limit: u8) -> Result<Self, RestError> {
        if !(1..=100).contains(&limit) {
            return Err(RestError::InvalidMessage);
        }
        Ok(Self {
            limit,
            cursor: None,
        })
    }

    pub const fn with_cursor(mut self, cursor: MessageCursor) -> Self {
        self.cursor = Some(cursor);
        self
    }

    pub(super) fn path(self, channel: ChannelId) -> String {
        let base = format!("/channels/{channel}/messages?limit={}", self.limit);
        match self.cursor {
            Some(MessageCursor::Before(id)) => format!("{base}&before={id}"),
            Some(MessageCursor::After(id)) => format!("{base}&after={id}"),
            Some(MessageCursor::Around(id)) => format!("{base}&around={id}"),
            None => base,
        }
    }
}

impl Default for MessagePage {
    fn default() -> Self {
        Self {
            limit: 50,
            cursor: None,
        }
    }
}

/// A text-only message. Mention parsing is disabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MessageDraft {
    content: String,
    allowed_mentions: AllowedMentions,
    #[serde(flatten)]
    nonce: Option<Nonce>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct AllowedMentions {
    parse: [(); 0],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Nonce {
    nonce: String,
    enforce_nonce: bool,
}

impl MessageDraft {
    pub fn new(content: impl Into<String>) -> Result<Self, RestError> {
        let content = content.into();
        validate_content(&content)?;
        Ok(Self {
            content,
            allowed_mentions: AllowedMentions { parse: [] },
            nonce: None,
        })
    }

    /// Makes Discord deduplicate sends for the same author and nonce during its
    /// short deduplication window. Allocate one stable nonce per intended message.
    pub fn with_nonce(mut self, nonce: impl Into<String>) -> Result<Self, RestError> {
        let nonce = nonce.into();
        if !(1..=25).contains(&nonce.chars().count()) {
            return Err(RestError::InvalidMessage);
        }
        self.nonce = Some(Nonce {
            nonce,
            enforce_nonce: true,
        });
        Ok(self)
    }
}

impl RestClient {
    /// Lists a page in the order returned by Discord.
    pub fn messages(
        &self,
        channel: ChannelId,
        page: MessagePage,
    ) -> Result<Vec<Message>, RestError> {
        let messages: Vec<Message> = self.get(Route::ListMessages(channel, page))?;
        check_identity(messages.iter().all(|message| message.channel_id == channel))?;
        Ok(messages)
    }

    pub fn send_message(
        &self,
        channel: ChannelId,
        draft: &MessageDraft,
    ) -> Result<Message, RestError> {
        let body = serde_json::to_vec(draft).map_err(|_| RestError::InvalidMessage)?;
        let message: Message =
            self.execute(Route::CreateMessage(channel), Some(body), |response| {
                decode_body(response.body_mut())
            })?;
        check_identity(message.channel_id == channel)?;
        Ok(message)
    }

    /// Replaces the text of the specified channel message with mentions disabled.
    pub fn edit_message(
        &self,
        channel: ChannelId,
        id: MessageId,
        content: &str,
    ) -> Result<Message, RestError> {
        validate_content(content)?;
        #[derive(Serialize)]
        struct Edit<'a> {
            content: &'a str,
            allowed_mentions: AllowedMentions,
        }
        let body = serde_json::to_vec(&Edit {
            content,
            allowed_mentions: AllowedMentions { parse: [] },
        })
        .map_err(|_| RestError::InvalidMessage)?;
        let message: Message =
            self.execute(Route::UpdateMessage(channel, id), Some(body), |response| {
                decode_body(response.body_mut())
            })?;
        check_identity(message.channel_id == channel && message.id == id)?;
        Ok(message)
    }

    pub fn delete_message(&self, channel: ChannelId, id: MessageId) -> Result<(), RestError> {
        self.execute(Route::DeleteMessage(channel, id), None, expect_no_content)
    }
}

fn validate_content(content: &str) -> Result<(), RestError> {
    if !(1..=2000).contains(&content.chars().count()) {
        return Err(RestError::InvalidMessage);
    }
    Ok(())
}
