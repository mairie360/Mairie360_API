use crate::realtime::presence;
use crate::realtime::state::AppState as RealtimeState;
use actix_web::http::StatusCode;
use actix_web::{get, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;

use crate::endpoints::v1::id::access::{require_chat_access, AccessDenied};

use crate::database::chats::get_chat::view::{
    ChatHeader, GetChatChangesQueryView, GetChatHeaderQueryView, GetChatQueryView, Message,
};
use crate::database::ids::bigint_from_sql;
use crate::endpoints::error::unexpected;
use crate::endpoints::v1::get::view::ChatView;
use crate::endpoints::v1::id::get::view::{GetChatQuery, GetChatResultView};
use crate::endpoints::v1::id::ChatPathParams;
use crate::endpoints::validation::ValidatedQuery;

#[derive(Debug, Clone, PartialEq)]
pub enum GetChatError {
    DatabaseError,
    UnknownChat,
    NotFound,
}

impl std::fmt::Display for GetChatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GetChatError::NotFound => write!(f, "Unknown chat."),
            GetChatError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            GetChatError::UnknownChat => {
                write!(f, "Unknown chat.")
            }
        }
    }
}

impl ResponseError for GetChatError {
    fn status_code(&self) -> StatusCode {
        match self {
            GetChatError::NotFound => StatusCode::NOT_FOUND,
            GetChatError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            GetChatError::UnknownChat => StatusCode::BAD_REQUEST,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

async fn trigger_get_chat(
    state: web::Data<AppState>,
    chat_id: u64,
    user_id: u64,
    query: GetChatQuery,
) -> Result<GetChatResultView, GetChatError> {
    let limit = query.limit();
    let header = GetChatHeaderQueryView::new(chat_id, user_id);
    let db = state.get_smart_db();
    let read_header = async {
        db.fetch_one::<ChatHeader, _>(&header).await.map_err(|e| {
            unexpected("get chat header", e);
            GetChatError::DatabaseError
        })
    };

    if let Some((since, since_id)) = query.cursor() {
        // Incremental read: the cursor comes from the rows themselves, the header is read in
        // parallel. One extra row tells whether more changes remain.
        let view = GetChatChangesQueryView::new(chat_id, since, since_id, limit + 1);
        let (rows, header) = tokio::try_join!(
            async {
                db.fetch_all::<Message, _>(&view).await.map_err(|e| {
                    unexpected("get chat changes", e);
                    GetChatError::DatabaseError
                })
            },
            read_header,
        )?;
        return Ok(GetChatResultView::from_changes(
            ChatView::from(header.chat),
            rows,
            limit,
            since,
            since_id,
        ));
    }

    // History. The header carries the cursor of the latest change: it is read *before* the page,
    // so that a change committed in between is after the cursor (read again by the next
    // incremental read) rather than missed. One extra row tells whether older messages remain.
    let header = read_header.await?;
    let view = GetChatQueryView::new(chat_id, query.before(), limit + 1);
    let rows = db.fetch_all::<Message, _>(&view).await.map_err(|e| {
        unexpected("get chat", e);
        GetChatError::DatabaseError
    })?;

    Ok(
        GetChatResultView::from_newest_first(ChatView::from(header.chat), rows, limit).with_cursor(
            header.latest_change_at,
            bigint_from_sql(header.latest_change_id),
        ),
    )
}

#[utoipa::path(
    get,
    path = "",
    summary = "Read the messages of a chat",
    description = "Returns the chat itself and one page of its messages, **without modifying** the caller's unread counter. Only \
                   the explicit acknowledgement `POST /api/v1/chats/{chat_id}/read/` lowers it, so polling this route never \
                   marks messages as read.\n\n\
                   **Pagination:** without `before`, the `limit` latest messages (50 by default, 100 at most); the \
                   page is returned oldest first. When `has_more` is `true`, call again with `before=<next_before>` \
                   to get the previous page; the last page has `has_more: false` and `next_before: null`. Message \
                   ids grow in posting order within a chat, so pages never overlap nor skip a message.\n\n\
                   **`chat`** is the chat as the list shows it (`GET /api/v1/chats/`): `name` to display (the other \
                   participant's full name for a direct chat), `kind`, `contact_id`, `member_count` and the caller's \
                   `unread_count`. Together with `GET /api/v1/chats/{chat_id}/users/` for the members' names, it is all \
                   that is needed to open a chat. A direct chat is private to its two participants: an administrator \
                   who is not one of them gets the same `404` as for an unknown chat.\n\n\
                   **Quotes:** a message that answers another has its `citation` id and a `quoted` object (author and \
                   first 100 characters, `deleted: false`), also when the quoted message is older than the page. Once \
                   the quoted message is deleted, `citation` stays and `quoted` is `{ id, deleted: true }`, \
                   without its author nor its content.\n\n\
                   **Deleted messages** are tombstones: the history (without `since`) never returns them.\n\n\
                   **Incremental read** (MAIR-524, replaces reloading the open chat): `since=<next_since>&since_id=<next_since_id>` \
                   returns only the messages **posted, edited or deleted** after that cursor, in change order \
                   (`updated_at`, then `id`), at most `limit`. A deleted message comes as a tombstone \
                   (`deleted: true`, empty `content`, `citation` and `quoted` `null`): remove it, and show the \
                   `quoted` of the messages that cite it as deleted. An edited one comes again with its new `content` and \
                   `edited_at`. Every response carries the next cursor (`next_since`, `next_since_id`): the last \
                   row returned, or the cursor received when nothing changed (`messages` empty). When `has_more` \
                   is `true`, call again at once with it. Start from the `next_since` / `next_since_id` of the \
                   history response: changes are ordered by commit within a chat, so a cursor never skips one. \
                   `since` and `before` are mutually exclusive (`400`). `GET /api/v1/chats/ws` signals when to \
                   read (`NEW_MSG`, `MSG_EDITED`, `MSG_DELETED`).\n\n\
                   Only the members of the chat and administrators may call this route. Anyone else gets the same \
                   `404` as for an unknown chat.",
    responses(
        (
            status = 200,
            description = "The chat and one page of its messages: the history oldest first, or (with `since`) the changes after the cursor in change order, tombstones included.",
            body = GetChatResultView,
            example = json!({
                "chat": { "id": 5, "name": "Urban planning department", "kind": "group", "contact_id": null, "member_count": 8, "unread_count": 3, "last_activity_at": "2026-09-16T09:14:30.105822Z" },
                "messages": [
                    {
                        "id": 117,
                        "content": "Any news about the building permit for rue Pasteur?",
                        "sender_id": 51,
                        "created_at": "2026-09-16T09:05:00Z",
                        "citation": null,
                        "quoted": null,
                        "edited_at": null,
                        "updated_at": "2026-09-16T09:05:00.331207Z",
                        "deleted": false
                    },
                    {
                        "id": 118,
                        "content": "The meeting is moved to 3 pm.",
                        "sender_id": 42,
                        "created_at": "2026-09-16T09:12:00Z",
                        "citation": 117,
                        "quoted": { "id": 117, "sender_id": 51, "excerpt": "Any news about the building permit for rue Pasteur?", "deleted": false },
                        "edited_at": "2026-09-16T09:14:30.105822Z",
                        "updated_at": "2026-09-16T09:14:30.105822Z",
                        "deleted": false
                    }
                ],
                "has_more": true,
                "next_before": 117,
                "next_since": "2026-09-16T09:14:30.105822Z",
                "next_since_id": 118
            })
        ),
        (
            status = 400,
            description = "A URL segment is not an integer, `before` / `limit` / `since_id` is out of range (`before` 1 to 9223372036854775807, `limit` 1 to 100, `since_id` 0 to 9223372036854775807), `since` is not an RFC 3339 date-time (an unencoded `+` of an offset reads as a space), `since` is combined with `before`, or `since_id` comes without `since`.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `limit`: must be between 1 and 100")
        ),
        (
            status = 401,
            description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 404,
            description = "No chat matches `chat_id`, or the caller is neither one of its members nor an administrator (never for a direct chat the administrator is not in) (both cases are deliberately indistinguishable).",
            body = String,
            content_type = "text/plain",
            example = json!("Unknown chat.")
        ),
        (
            status = 500,
            description = "Database error.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    params(
        ChatPathParams,
        GetChatQuery
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Chats",
)]
#[get("/")]
pub async fn get_chat(
    state: web::Data<AppState>,
    realtime: Option<web::Data<RealtimeState>>,
    user: AuthenticatedUser,
    params: web::Path<ChatPathParams>,
    query: ValidatedQuery<GetChatQuery>,
) -> Result<impl Responder, GetChatError> {
    let chat_id = params.chat_id;
    require_chat_access(&state, chat_id, user.id).await?;
    let mut result = trigger_get_chat(state.clone(), chat_id, user.id, query.into_inner()).await?;
    let realtime = realtime.as_ref().map(|data| data.get_ref());
    presence::annotate(realtime, &state, std::slice::from_mut(result.chat_mut())).await;
    Ok(HttpResponse::Ok().json(result))
}

impl From<AccessDenied> for GetChatError {
    fn from(denied: AccessDenied) -> Self {
        match denied {
            AccessDenied::NotFound => GetChatError::NotFound,
            AccessDenied::DatabaseError => GetChatError::DatabaseError,
        }
    }
}
