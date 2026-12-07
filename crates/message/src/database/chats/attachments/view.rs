//! `message_attachments` (Database `releases/v4.1.0/03`): the files of the messages, stored in the
//! object storage of the API under `messages/<chat>/<uuid>`.
//!
//! A member signs an upload for a chat (a pending row, `message_id` NULL), sends the file straight
//! to the bucket, then names it when they post their message. Only the uploader may name it, only
//! in the chat it was signed for and only once.

use std::fmt::Display;

use crate::database::ids::{bigint_to_sql, id_to_sql};
use mairie360_api_lib::database::db_interface::{ApiRequestDto, QueryParam};

/// Records the upload `object_key` that `user_id` signed for chat `chat_id`: answers the id of
/// the pending attachment.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SignAttachmentQueryView {
    params: Vec<QueryParam>,
}

impl SignAttachmentQueryView {
    pub fn new(
        chat_id: u64,
        user_id: u64,
        object_key: &str,
        file_name: &str,
        content_type: &str,
        size_bytes: u64,
    ) -> Self {
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(chat_id)),
                QueryParam::I32(id_to_sql(user_id)),
                QueryParam::Text(object_key.to_string()),
                QueryParam::Text(file_name.to_string()),
                QueryParam::Text(content_type.to_string()),
                QueryParam::I64(bigint_to_sql(size_bytes)),
            ],
        }
    }
}

impl Display for SignAttachmentQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SignAttachmentQueryView: {:?}", self.params)
    }
}

impl ApiRequestDto for SignAttachmentQueryView {
    fn query_sql(&self) -> &'static str {
        "INSERT INTO message_attachments \
             (conversation_id, uploader_id, object_key, file_name, content_type, size_bytes) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

/// A pending attachment `user_id` signed for chat `chat_id`, locked until the message that names
/// it is committed. No row (`DbError::NotFound`) when it is unknown, signed for another chat, by
/// someone else, or already named by a message.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PendingAttachmentQueryView {
    params: Vec<QueryParam>,
}

impl PendingAttachmentQueryView {
    pub fn locking(attachment_id: u64, chat_id: u64, user_id: u64) -> Self {
        Self {
            params: vec![
                QueryParam::I64(bigint_to_sql(attachment_id)),
                QueryParam::I32(id_to_sql(chat_id)),
                QueryParam::I32(id_to_sql(user_id)),
            ],
        }
    }
}

impl Display for PendingAttachmentQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PendingAttachmentQueryView: {:?}", self.params)
    }
}

impl ApiRequestDto for PendingAttachmentQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT to_jsonb(t) FROM ( \
             SELECT id, object_key, size_bytes FROM message_attachments \
             WHERE id = $1 AND conversation_id = $2 AND uploader_id = $3 AND message_id IS NULL \
             FOR UPDATE \
         ) t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

/// What the API checks in the bucket before a message names a pending attachment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingAttachment {
    pub id: i64,
    pub object_key: String,
    pub size_bytes: i64,
}

/// Names attachment `attachment_id` by message `message_id` (of the same chat: the composite
/// foreign key of the table refuses any other).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AttachToMessageQueryView {
    params: Vec<QueryParam>,
}

impl AttachToMessageQueryView {
    pub fn new(attachment_id: u64, message_id: u64) -> Self {
        Self {
            params: vec![
                QueryParam::I64(bigint_to_sql(attachment_id)),
                QueryParam::I64(bigint_to_sql(message_id)),
            ],
        }
    }
}

impl Display for AttachToMessageQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AttachToMessageQueryView: {:?}", self.params)
    }
}

impl ApiRequestDto for AttachToMessageQueryView {
    fn query_sql(&self) -> &'static str {
        "UPDATE message_attachments SET message_id = $2 WHERE id = $1 AND message_id IS NULL"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

/// Attachment `attachment_id` of chat `chat_id`, when a message of the chat that is not deleted
/// names it. No row (`DbError::NotFound`) otherwise: pending, of another chat, or of a deleted
/// message.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SentAttachmentQueryView {
    params: Vec<QueryParam>,
}

impl SentAttachmentQueryView {
    pub fn new(chat_id: u64, attachment_id: u64) -> Self {
        Self {
            params: vec![
                QueryParam::I64(bigint_to_sql(attachment_id)),
                QueryParam::I32(id_to_sql(chat_id)),
            ],
        }
    }
}

impl Display for SentAttachmentQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SentAttachmentQueryView: {:?}", self.params)
    }
}

impl ApiRequestDto for SentAttachmentQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT to_jsonb(t) FROM ( \
             SELECT a.id, a.message_id, a.object_key, a.file_name, a.content_type, a.size_bytes \
             FROM message_attachments a \
             JOIN messages m ON m.id = a.message_id AND m.conversation_id = a.conversation_id \
             WHERE a.id = $1 AND a.conversation_id = $2 AND m.deleted_at IS NULL \
         ) t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

/// A file a member may download.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SentAttachment {
    pub id: i64,
    pub message_id: i64,
    pub object_key: String,
    pub file_name: String,
    pub content_type: String,
    pub size_bytes: i64,
}
