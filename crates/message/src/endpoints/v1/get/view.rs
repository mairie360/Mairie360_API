use chrono::{DateTime, Utc};
use utoipa::{IntoParams, ToSchema};

use crate::database::chats::get_chats::view::GetChatsQueryResultView;
use crate::database::ids::id_from_sql;
use crate::endpoints::pagination::{split_page, PageQuery};
use crate::endpoints::validation::{Validate, ValidationError, MAX_TITLE_LENGTH};

/// Kind of a chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ChatKind {
    /// Conversation between exactly two agents, opened with `POST /api/v1/chats/direct/`: one per pair,
    /// `contact_id` is the other participant. Hiding it (`DELETE /api/v1/chats/{chat_id}/users/{own id}/`)
    /// only removes it from the list until the next message.
    Direct,
    /// Any other chat, created with `POST /api/v1/chats/`: titled, with members added and removed by its
    /// creator or an administrator.
    Group,
}

impl ChatKind {
    /// `conversations.kind` → kind; anything but `direct` is a group chat.
    pub fn from_sql(kind: &str) -> Self {
        if kind == "direct" {
            ChatKind::Direct
        } else {
            ChatKind::Group
        }
    }
}

/// A chat of the caller, with their number of unread messages.
#[derive(Debug, Clone, PartialEq, serde::Serialize, ToSchema)]
pub struct ChatView {
    /// Id of the chat, to use as `chat_id` in `/api/v1/chats/{chat_id}/`.
    #[schema(example = 5)]
    id: u64,
    /// Name to display. A group chat: its title (empty string when it has none). A direct chat: the
    /// full name of the other participant ("First Last"), computed by the API. Never `null`.
    #[schema(example = "Urban planning department")]
    name: String,
    /// `direct` (two agents, see `contact_id`) or `group`.
    #[schema(example = "group")]
    kind: ChatKind,
    /// Core API id of the other participant of a direct chat, also when they hid it on their side.
    /// `null` for a group chat.
    #[schema(example = json!(null), nullable = true, required = true)]
    contact_id: Option<u64>,
    /// Number of members of a group chat (those who did not leave it); always 2 for a direct chat,
    /// whose participants never change. The ids and names of the members are read with
    /// `GET /api/v1/chats/{chat_id}/users/`.
    #[schema(example = 8)]
    member_count: u32,
    /// Messages the caller has not acknowledged yet. Reading `GET /api/v1/chats/{chat_id}/` does not
    /// change it, only `POST /api/v1/chats/{chat_id}/read/` does.
    #[schema(example = 3)]
    unread_count: i32,
    /// Date of the creation of the chat or of the last change of one of its messages (posted,
    /// edited, deleted). The cursor of `GET /api/v1/chats/?since=`; read receipts and member changes do
    /// not move it.
    #[schema(value_type = String, format = DateTime, example = "2026-09-16T09:12:00.482113Z")]
    last_activity_at: DateTime<Utc>,
    /// Start (200 characters) of the latest message of the chat written by a member and not deleted (system
    /// notes such as member changes are skipped), to preview it
    /// in the list. `null` for a chat without message.
    #[schema(example = "See you at 5 pm", nullable = true, required = true)]
    last_message: Option<String>,
    /// Sending date of that message; `null` for a chat without message.
    #[schema(value_type = Option<String>, format = DateTime, example = "2026-09-16T09:12:00.482113Z", nullable = true, required = true)]
    last_message_at: Option<DateTime<Utc>>,
    /// Whether the other participant of a direct chat is connected to the platform (a WebSocket
    /// open on `/api/v1/chats/ws`). `null` for a group chat.
    #[schema(example = json!(true), nullable = true, required = true)]
    contact_online: Option<bool>,
    /// Names of the groups (departments) of the contact of a direct chat, comma-separated. `null`
    /// for a group chat or a contact who belongs to none.
    #[schema(example = "Urban planning", nullable = true, required = true)]
    contact_department: Option<String>,
}

impl ChatView {
    pub fn new(
        id: u64,
        name: String,
        kind: ChatKind,
        contact_id: Option<u64>,
        member_count: u32,
        unread_count: i32,
        last_activity_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            name,
            kind,
            contact_id,
            member_count,
            unread_count,
            last_activity_at,
            last_message: None,
            last_message_at: None,
            contact_online: None,
            contact_department: None,
        }
    }

    pub fn with_contact_department(mut self, contact_department: Option<String>) -> Self {
        self.contact_department = contact_department;
        self
    }

    pub fn contact_department(&self) -> Option<&str> {
        self.contact_department.as_deref()
    }

    /// Records whether the contact of a direct chat is connected.
    pub fn set_contact_online(&mut self, online: bool) {
        self.contact_online = Some(online);
    }

    pub fn contact_online(&self) -> Option<bool> {
        self.contact_online
    }

    /// The latest message written by a member and not deleted, system notes skipped (none for a chat without one).
    pub fn with_last_message(
        mut self,
        last_message: Option<String>,
        last_message_at: Option<DateTime<Utc>>,
    ) -> Self {
        self.last_message = last_message;
        self.last_message_at = last_message_at;
        self
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> ChatKind {
        self.kind
    }

    pub fn contact_id(&self) -> Option<u64> {
        self.contact_id
    }

    pub fn member_count(&self) -> u32 {
        self.member_count
    }

    pub fn unread_count(&self) -> i32 {
        self.unread_count
    }

    pub fn last_activity_at(&self) -> DateTime<Utc> {
        self.last_activity_at
    }

    pub fn last_message(&self) -> Option<&str> {
        self.last_message.as_deref()
    }

    pub fn last_message_at(&self) -> Option<DateTime<Utc>> {
        self.last_message_at
    }
}

impl From<GetChatsQueryResultView> for ChatView {
    fn from(result: GetChatsQueryResultView) -> Self {
        Self::new(
            id_from_sql(result.id),
            result.title.unwrap_or_default(),
            ChatKind::from_sql(&result.kind),
            result.contact_id.map(id_from_sql),
            u32::try_from(result.member_count).unwrap_or_default(),
            result.unread_count,
            result.last_activity_at,
        )
        .with_last_message(result.last_message, result.last_message_at)
        .with_contact_department(result.contact_department)
    }
}

/// Longest `search` accepted: the longest name of a chat (`conversations.title` is `VARCHAR(150)`).
pub const MAX_SEARCH_LENGTH: usize = MAX_TITLE_LENGTH;

/// Page and search of `GET /api/v1/chats/`.
#[derive(Debug, Default, Clone, serde::Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ChatListQuery {
    /// Number of chats to return, 1 to 100. Default 50.
    #[param(example = 50, minimum = 1, maximum = 100)]
    limit: Option<u32>,
    /// Number of chats to skip: pass the previous `offset` plus the previous `limit` while
    /// `has_more` is `true`. Default 0.
    #[param(example = 0, minimum = 0)]
    offset: Option<u32>,
    /// Keeps the chats whose name contains this text, or in which a member other than the caller
    /// has a first name, a last name or a full name ("First Last" or "Last First") containing it:
    /// "motorway" finds the chat "Motorway project", "Xavier Bertrand" finds the direct chat with
    /// him and the group chats he belongs to. Case-insensitive (accents count); surrounding
    /// spaces are ignored; at most 150 characters, no control character. The page is taken from
    /// the filtered list.
    #[param(example = "Xavier Bertrand", max_length = 150)]
    search: Option<String>,
    /// Incremental refresh (MAIR-524): only the chats whose `last_activity_at` is after this
    /// date-time (RFC 3339, URL-encoded), i.e. created or with a message posted, edited or deleted
    /// since. The order and the pagination stay the same. Changes of different chats are not
    /// committed in date order: pass the greatest `last_activity_at` already seen minus a few
    /// seconds (the overlap only returns some chats again). A chat the caller was added to keeps its
    /// `last_activity_at`: reload the whole list when the stream reconnects.
    #[param(value_type = Option<String>, format = DateTime, example = "2026-09-16T09:12:00Z")]
    since: Option<DateTime<Utc>>,
}

impl ChatListQuery {
    pub fn new(limit: Option<u32>, offset: Option<u32>, search: Option<String>) -> Self {
        Self {
            limit,
            offset,
            search,
            since: None,
        }
    }

    /// The chats with activity after `since`.
    pub fn with_since(mut self, since: Option<DateTime<Utc>>) -> Self {
        self.since = since;
        self
    }

    pub fn since(&self) -> Option<DateTime<Utc>> {
        self.since
    }

    pub fn page(&self) -> PageQuery {
        PageQuery::new(self.limit, self.offset)
    }

    pub fn search(&self) -> Option<&str> {
        self.search.as_deref()
    }
}

impl Validate for ChatListQuery {
    fn validate(&self) -> Result<(), ValidationError> {
        self.page().validate()?;
        if let Some(search) = &self.search {
            if search.chars().count() > MAX_SEARCH_LENGTH {
                return Err(ValidationError::new(
                    "search",
                    &format!("must be at most {MAX_SEARCH_LENGTH} characters"),
                ));
            }
            if search.chars().any(char::is_control) {
                return Err(ValidationError::new(
                    "search",
                    "must not contain control characters",
                ));
            }
        }
        Ok(())
    }
}

/// One page of the chats of the caller, newest first.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct GetChatsResultView {
    /// Chats of the caller (matching `search` when given), newest first: at most `limit`. Empty
    /// when there is none or `offset` is past the last one.
    chats: Vec<ChatView>,
    /// `true` when more chats follow: call again with `offset` increased by `limit`.
    #[schema(example = false)]
    has_more: bool,
}

impl GetChatsResultView {
    pub fn new(chats: Vec<ChatView>, has_more: bool) -> Self {
        Self { chats, has_more }
    }

    /// Builds the page from the `limit + 1` rows fetched (see `pagination::split_page`).
    pub fn from_rows(rows: Vec<GetChatsQueryResultView>, limit: u32) -> Self {
        let (rows, has_more) = split_page(rows, limit);
        Self::new(rows.into_iter().map(ChatView::from).collect(), has_more)
    }

    pub fn chats(&self) -> &[ChatView] {
        &self.chats
    }

    pub fn chats_mut(&mut self) -> &mut [ChatView] {
        &mut self.chats
    }

    pub fn has_more(&self) -> bool {
        self.has_more
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(last_message: Option<&str>) -> GetChatsQueryResultView {
        GetChatsQueryResultView {
            id: 5,
            title: Some("Urban planning department".to_string()),
            kind: "group".to_string(),
            contact_id: None,
            member_count: 8,
            unread_count: 0,
            last_activity_at: Utc::now(),
            last_message: last_message.map(str::to_string),
            last_message_at: last_message.map(|_| Utc::now()),
            contact_department: None,
        }
    }

    #[test]
    fn mair_1375_a_chat_line_carries_its_latest_message() {
        let page = GetChatsResultView::from_rows(vec![row(Some("See you at 5 pm"))], 10);
        let chat = &page.chats()[0];
        assert_eq!(chat.last_message(), Some("See you at 5 pm"));
        assert!(chat.last_message_at().is_some());
        let json = serde_json::to_value(chat).unwrap();
        assert_eq!(json["last_message"], "See you at 5 pm");
        assert!(json["last_message_at"].is_string());
    }

    #[test]
    fn mair_1375_a_chat_without_message_serializes_null_keys() {
        let page = GetChatsResultView::from_rows(vec![row(None)], 10);
        let json = serde_json::to_value(&page.chats()[0]).unwrap();
        assert!(json["last_message"].is_null());
        assert!(json["last_message_at"].is_null());
    }

    #[test]
    fn mair_1375_a_row_without_the_new_columns_still_reads() {
        let row: GetChatsQueryResultView = serde_json::from_value(serde_json::json!({
            "id": 1, "title": null, "kind": "group", "contact_id": null, "member_count": 2,
            "unread_count": 0, "last_activity_at": "2026-09-16T09:12:00Z"
        }))
        .unwrap();
        assert!(row.last_message.is_none());
    }
}
