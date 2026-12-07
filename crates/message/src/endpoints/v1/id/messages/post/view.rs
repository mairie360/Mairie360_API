use crate::endpoints::v1::id::attachments::rules::MAX_ATTACHMENTS_PER_MESSAGE;
use crate::endpoints::v1::id::get::view::{MessageLinkView, MessageView};
use crate::endpoints::v1::id::messages::tags::MessageTags;
use crate::endpoints::validation::{
    check_description, Validate, ValidationError, MAX_MESSAGE_ID, MAX_MESSAGE_LENGTH,
};
use utoipa::ToSchema;

/// Message to post in the chat of the path.
#[derive(Debug, serde::Deserialize, ToSchema)]
pub struct PostMessageView {
    /// Id of the message this one answers, in the same chat. Optional (`null` or absent).
    #[schema(example = 118, minimum = 1)]
    citation: Option<u64>,
    /// Content of the message: not blank, except for a message that only carries files
    /// (`attachment_ids`), which may be empty.
    #[schema(max_length = 5000, example = "The meeting is moved to 3 pm.")]
    content: String,
    /// Files the message carries: ids of attachments the author signed for this chat
    /// (`POST /api/v1/chats/{chat_id}/attachments/`) whose file is in the storage, not named by
    /// another message yet. At most 10, no duplicate. Absent or `null`: none.
    #[schema(example = json!([31]), max_items = 10)]
    #[serde(default)]
    attachment_ids: Option<Vec<u64>>,
    /// Core API ids of the members the message mentions (MAIR-1155): non-excluded members of the
    /// chat, at most 50, no duplicate. Absent or `null`: none.
    #[schema(example = json!([51]), max_items = 50)]
    #[serde(default)]
    mentions: Option<Vec<u64>>,
    /// Whether the message mentions every member of the chat (`@everyone`, MAIR-1155). Absent or `null`: none.
    #[schema(example = false)]
    #[serde(default)]
    mentions_everyone: Option<bool>,
    /// Ids of the groups the message mentions (MAIR-1155): groups at least one member of the chat
    /// belongs to (`GET /api/v1/chats/{chat_id}/mention-groups/`), at most 50, no duplicate. Their
    /// members present in the chat are notified (`MENTIONED`). Absent or `null`: none.
    #[schema(example = json!([]), max_items = 50)]
    #[serde(default)]
    group_mentions: Option<Vec<u64>>,
    /// Business objects the message links to (MAIR-1155): projects, tasks or events the author
    /// may read, at most 50, no duplicate. Absent or `null`: none.
    #[schema(max_items = 50)]
    #[serde(default)]
    links: Option<Vec<MessageLinkView>>,
}

impl PostMessageView {
    pub fn new(citation: Option<u64>, content: String) -> Self {
        Self {
            citation,
            content,
            attachment_ids: None,
            mentions: None,
            mentions_everyone: None,
            group_mentions: None,
            links: None,
        }
    }

    /// Mentions and links of the message.
    pub fn tags(&self) -> MessageTags {
        MessageTags {
            mentions: self.mentions.clone(),
            mentions_everyone: self.mentions_everyone,
            group_mentions: self.group_mentions.clone(),
            links: self.links.clone(),
        }
    }

    pub fn citation(&self) -> Option<u64> {
        self.citation
    }

    pub fn content(&self) -> &str {
        &self.content
    }

    /// Ids of the attachments the message names, empty for none.
    pub fn attachment_ids(&self) -> &[u64] {
        self.attachment_ids.as_deref().unwrap_or_default()
    }

    pub fn with_attachments(mut self, attachment_ids: Vec<u64>) -> Self {
        self.attachment_ids = Some(attachment_ids);
        self
    }
}

/// Message posted.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct PostMessageResultView {
    /// Id given to the message.
    #[schema(example = 101)]
    id: u64,
    /// The message as `GET /api/v1/chats/{chat_id}/` reads it, with the `quoted` message it answers, so the
    /// author can show it at once.
    message: MessageView,
}

impl PostMessageResultView {
    pub fn new(message: MessageView) -> Self {
        Self {
            id: message.id(),
            message,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn message(&self) -> &MessageView {
        &self.message
    }
}

impl Validate for PostMessageView {
    fn validate(&self) -> Result<(), ValidationError> {
        let attachments = self.attachment_ids();
        if self.content.trim().is_empty() && attachments.is_empty() {
            return Err(ValidationError::new("content", "must not be empty"));
        }
        if attachments.len() > MAX_ATTACHMENTS_PER_MESSAGE {
            return Err(ValidationError::new(
                "attachment_ids",
                &format!("must hold at most {MAX_ATTACHMENTS_PER_MESSAGE} ids"),
            ));
        }
        if attachments.iter().any(|&id| id == 0 || id > MAX_MESSAGE_ID) {
            return Err(ValidationError::new(
                "attachment_ids",
                &format!("must hold ids between 1 and {MAX_MESSAGE_ID}"),
            ));
        }
        let mut unique = attachments.to_vec();
        unique.sort_unstable();
        unique.dedup();
        if unique.len() != attachments.len() {
            return Err(ValidationError::new(
                "attachment_ids",
                "must not hold the same id twice",
            ));
        }
        if matches!(self.citation, Some(id) if id == 0 || id > MAX_MESSAGE_ID) {
            return Err(ValidationError::new(
                "citation",
                &format!("must be a message id between 1 and {MAX_MESSAGE_ID}"),
            ));
        }
        check_description("content", &self.content, MAX_MESSAGE_LENGTH)?;
        self.tags().validate()
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::*;

    #[test]
    fn mair_1321_a_message_may_only_carry_files() {
        let view = PostMessageView::new(None, String::new()).with_attachments(vec![31]);
        assert!(view.validate().is_ok());
        let empty = PostMessageView::new(None, "  ".to_string());
        assert!(empty.validate().is_err());
    }

    #[test]
    fn mair_1321_attachment_ids_are_bounded_and_unique() {
        for ids in [
            vec![0],
            vec![31, 31],
            (1..=11).collect::<Vec<u64>>(),
            vec![u64::MAX],
        ] {
            let error = PostMessageView::new(None, "x".to_string())
                .with_attachments(ids.clone())
                .validate()
                .unwrap_err()
                .to_string();
            assert!(error.contains("`attachment_ids`"), "{ids:?}: {error}");
        }
    }
}
