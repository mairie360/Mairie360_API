use actix_web::http::StatusCode;
use actix_web::{post, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::smart_db::SmartTransaction;
use mairie360_api_lib::state::AppState;

use crate::endpoints::v1::id::access::{
    begin, commit, require_chat_access_in, AccessDenied, NotAMember, NOT_A_MEMBER_MESSAGE,
};

use crate::database::chats::add_message_to_chat::view::PostMessageInChatQueryView;
use crate::database::chats::attachments::view::{
    AttachToMessageQueryView, PendingAttachment, PendingAttachmentQueryView,
};
use crate::database::chats::get_chat::view::{GetMessageQueryView, Message};
use crate::database::chats::reveal_direct_chat::view::RevealDirectChatQueryView;
use crate::database::ids::bigint_from_sql;
use crate::endpoints::error::{classify, unexpected, DbFailure};
use crate::endpoints::v1::id::get::view::MessageView;
use crate::endpoints::v1::id::messages::post::view::{PostMessageResultView, PostMessageView};
use crate::endpoints::v1::id::messages::tags::{
    check_tags, mention_recipients, notify_mentions, write_tags, TagsFailure,
};
use crate::endpoints::v1::id::ChatPathParams;
use crate::endpoints::validation::ValidatedJson;
use crate::realtime::state::ChatEvent;
use object_storage::FileStorage;

#[derive(Debug, Clone, PartialEq)]
pub enum PosteMessageError {
    DatabaseError,
    UnknownChat,
    UnknownCitation,
    NotAMember,
    /// A mention or link the author may not make (MAIR-1155): the body of the `400`.
    RefusedTag(&'static str),
    /// A file of `attachment_ids` the message may not carry: the body of the `400`.
    RefusedAttachment(&'static str),
    /// `attachment_ids` while the API runs without file storage.
    NoStorage,
    /// The file storage could not be read.
    StorageError,
}

/// Body of the `400` answered for an attachment id the author may not use.
pub const NOT_A_PENDING_ATTACHMENT_MESSAGE: &str =
    "`attachment_ids` names a file that is not a pending upload of yours in this chat.";
/// Body of the `400` answered when a file was not (fully) sent to the storage.
pub const FILE_NOT_RECEIVED_MESSAGE: &str =
    "A file of `attachment_ids` was not received by the storage: send it again.";

impl std::fmt::Display for PosteMessageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PosteMessageError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            PosteMessageError::UnknownChat => write!(f, "Unknown chat."),
            PosteMessageError::UnknownCitation => {
                write!(f, "`citation` is not a message of this chat.")
            }
            PosteMessageError::NotAMember => f.write_str(NOT_A_MEMBER_MESSAGE),
            PosteMessageError::RefusedTag(message)
            | PosteMessageError::RefusedAttachment(message) => f.write_str(message),
            PosteMessageError::NoStorage => {
                f.write_str(crate::endpoints::v1::id::attachments::endpoint::NO_STORAGE_MESSAGE)
            }
            PosteMessageError::StorageError => {
                write!(f, "An error occurred while accessing the file storage.")
            }
        }
    }
}

impl ResponseError for PosteMessageError {
    fn status_code(&self) -> StatusCode {
        match self {
            PosteMessageError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            PosteMessageError::UnknownChat => StatusCode::NOT_FOUND,
            PosteMessageError::UnknownCitation
            | PosteMessageError::RefusedTag(_)
            | PosteMessageError::RefusedAttachment(_) => StatusCode::BAD_REQUEST,
            PosteMessageError::NoStorage => StatusCode::SERVICE_UNAVAILABLE,
            PosteMessageError::StorageError => StatusCode::BAD_GATEWAY,
            PosteMessageError::NotAMember => StatusCode::FORBIDDEN,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

/// The message posted, the members it mentions and their notifications.
struct Posted {
    result: PostMessageResultView,
    mentioned: Vec<u64>,
    notifications: notification::Emitted,
}

/// Names the pending attachments `ids` by message `message_id`: each must be a pending upload of
/// `user_id` for chat `chat_id` (locked until the commit, so two messages cannot take the same
/// file) whose object is in the storage with the size that was signed.
async fn attach_files(
    tx: &mut SmartTransaction,
    storage: Option<&dyn FileStorage>,
    chat_id: u64,
    user_id: u64,
    message_id: u64,
    ids: &[u64],
) -> Result<(), PosteMessageError> {
    if ids.is_empty() {
        return Ok(());
    }
    let storage = storage.ok_or(PosteMessageError::NoStorage)?;
    for &id in ids {
        let pending: PendingAttachment = tx
            .fetch_one(&PendingAttachmentQueryView::locking(id, chat_id, user_id))
            .await
            .map_err(|e| match classify("pending attachment", e) {
                DbFailure::NotFound => {
                    PosteMessageError::RefusedAttachment(NOT_A_PENDING_ATTACHMENT_MESSAGE)
                }
                _ => PosteMessageError::DatabaseError,
            })?;
        let stored = storage
            .object_size(&pending.object_key)
            .await
            .map_err(|error| {
                tracing::error!(context = "attach_files", "{error}");
                PosteMessageError::StorageError
            })?;
        if stored != u64::try_from(pending.size_bytes).ok() {
            return Err(PosteMessageError::RefusedAttachment(
                FILE_NOT_RECEIVED_MESSAGE,
            ));
        }
        tx.execute(&AttachToMessageQueryView::new(id, message_id))
            .await
            .map_err(|e| {
                unexpected("attach file", e);
                PosteMessageError::DatabaseError
            })?;
    }
    Ok(())
}

async fn trigger_post_message(
    tx: &mut SmartTransaction,
    storage: Option<&dyn FileStorage>,
    user_id: u64,
    view: PostMessageView,
    chat_id: u64,
    is_direct: bool,
) -> Result<Posted, PosteMessageError> {
    let tags = view.tags();
    check_tags(tx, chat_id, user_id, &tags).await?;
    if is_direct {
        // A participant who hid the direct chat sees it again, before the insert so that the
        // unread-counter trigger counts this message for them.
        tx.execute(&RevealDirectChatQueryView::new(chat_id))
            .await
            .map_err(|e| {
                unexpected("reveal direct chat", e);
                PosteMessageError::DatabaseError
            })?;
    }
    let insert =
        PostMessageInChatQueryView::replying_to(chat_id, user_id, view.content(), view.citation())
            .mentioning_everyone(tags.mentions_everyone.unwrap_or(false));
    let result = tx.fetch_scalar::<i64, _>(&insert).await.map_err(|e| {
        match classify("post message", e) {
            // fk_messages_reply_to: the quoted message is unknown or in another chat.
            DbFailure::ForeignKey(message) if message.contains("reply_to") => {
                PosteMessageError::UnknownCitation
            }
            DbFailure::ForeignKey(_) => PosteMessageError::UnknownChat,
            // The quoted message is deleted (tombstone): nothing was inserted.
            DbFailure::NotFound => PosteMessageError::UnknownCitation,
            _ => PosteMessageError::DatabaseError,
        }
    })?;

    let message_id = bigint_from_sql(result);
    write_tags(tx, message_id, &tags).await?;
    attach_files(
        tx,
        storage,
        chat_id,
        user_id,
        message_id,
        view.attachment_ids(),
    )
    .await?;
    let mentioned = if tags.has_lists() || tags.mentions_everyone == Some(true) {
        mention_recipients(tx, message_id).await?
    } else {
        Vec::new()
    };
    let notifications = notify_mentions(tx, chat_id, user_id, message_id, &mentioned).await?;
    // Read back in the same transaction: the author gets the message with its quote, tags and
    // reactions exactly as the history will return it.
    let message: Message = tx
        .fetch_one(&GetMessageQueryView::new(chat_id, message_id))
        .await
        .map_err(|e| {
            unexpected("read posted message", e);
            PosteMessageError::DatabaseError
        })?;
    Ok(Posted {
        result: PostMessageResultView::new(MessageView::from(message)),
        mentioned,
        notifications,
    })
}

#[utoipa::path(
    post,
    params(ChatPathParams),
    path = "",
    summary = "Post a message",
    description = "Adds a message to a chat and pushes a `ChatSignal` on the WebSocket of every other connected \
                   member. The author is taken from the JWT, never from the body.\n\n \
                   `citation` is optional: the id of the message this one answers. It must be a message of the \
                   same chat and not deleted (`400` otherwise) and is read back as `citation` by \
                   `GET /api/v1/chats/{chat_id}/`, also once the quoted message is deleted (`quoted` is then \
                   `{ id, deleted: true }`).\n\n \
                   The signal is `NEW_MSG` with the new `message_id`, pushed once the message is committed.\n\n \
                   The response holds the id given to the message and the `message` itself as \
                   `GET /api/v1/chats/{chat_id}/` reads it (with the `quoted` message it answers).\n\n \
                   **Mentions and links** (MAIR-1155, optional): `mentions` (members of the chat), \
                   `mentions_everyone`, `group_mentions` (groups one of the members belongs to, see \
                   `GET /api/v1/chats/{chat_id}/mention-groups/`) and `links` (`{kind: project | task | event, id}` the \
                   author may read). They are read back on the message by `GET /api/v1/chats/{chat_id}/`. Every member \
                   mentioned (by id, by `@everyone` or through a group) but the author also gets a `MENTIONED` \
                   signal and a `mention` notification (`GET /api/v1/notifications/`, unless they turned the \
                   messaging notifications off). A tag the author may not make answers `400` and posts nothing.\n\n \
                   **Files** (optional): `attachment_ids` names up to 10 attachments the author signed for \
                   this chat (`POST /api/v1/chats/{chat_id}/attachments/`) and sent to the storage. Each must \
                   be a pending upload of the author in this chat whose file was received with the signed \
                   size (`400` otherwise, nothing posted); it is then read back in `attachments`. A message \
                   that carries files may have an empty `content`.\n\n \
                   In a **direct** chat, a participant who hid it sees it again (in `GET /api/v1/chats/`, with this \
                   message unread, and on their WebSocket): a direct chat is only hidden until its next message.\n\n \
                   Only the members of the chat may post. An administrator who is not a member of a group chat \
                   gets `403` (administrators read and moderate, they do not take part); anyone else, an \
                   administrator outside a direct chat included, gets the same `404` as for an unknown chat.",
    responses(
        (
            status = 200,
            description = "Message posted. The body holds its id and the message as the history reads it.",
            body = PostMessageResultView,
            example = json!({
                "id": 101,
                "message": {
                    "id": 101,
                    "content": "The meeting is moved to 3 pm.",
                    "sender_id": 42,
                    "created_at": "2026-09-16T09:12:00Z",
                    "citation": 118,
                    "quoted": { "id": 118, "sender_id": 51, "excerpt": "Any news about the building permit for rue Pasteur?", "deleted": false },
                    "edited_at": null,
                    "updated_at": "2026-09-16T09:12:00.331207Z",
                    "deleted": false,
                    "kind": "user",
                    "system_event": null,
                    "mentions": [42],
                    "mentions_everyone": false,
                    "group_mentions": [],
                    "links": [],
                    "reactions": [],
                    "attachments": [{ "id": 31, "file_name": "Compte rendu.pdf", "content_type": "application/pdf", "size_bytes": 245760 }]
                }
            })
        ),
        (
            status = 400,
            description = "Malformed JSON body, `chat_id` not an integer, `content` breaking its rules (not blank, at most 5000 characters, no control character other than line breaks and tabs), `citation` above 9223372036854775807, `citation` not a message of this chat or a deleted one (`` `citation` is not a message of this chat.``), `mentions` / `group_mentions` / `links` holding more than 50 entries, a duplicate or an id outside 1..=2147483647, a mention of a user who is not a member of the chat, a group no member belongs to, a link to an object that does not exist or that the author may not read, `attachment_ids` holding more than 10 ids or a duplicate, or naming a file that is not a pending upload of the author in this chat or that the storage did not receive.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `content`: must be at most 5000 characters")
        ),
        (
            status = 401,
            description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 403,
            description = "The caller is an administrator who is not a member of the chat.",
            body = String,
            content_type = "text/plain",
            example = json!("Administrators may only read and moderate a chat they are not a member of.")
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
        (
            status = 502,
            description = "`attachment_ids` given and the file storage could not be read.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the file storage.")
        ),
        (
            status = 503,
            description = "`attachment_ids` given while the API runs without file storage.",
            body = String,
            content_type = "text/plain",
            example = json!("Attachments are not available: no file storage is configured.")
        ),
    ),
    request_body(
        content = PostMessageView,
        description = "Content of the message and, optionally, the message it answers.",
        example = json!({ "content": "The meeting is moved to 3 pm.", "citation": 118, "mentions": [42], "mentions_everyone": false, "group_mentions": [], "links": [] })
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Messages",
)]
#[post("/")]
pub async fn post_message(
    state: web::Data<AppState>,
    sse_state: web::Data<crate::realtime::state::AppState>,
    storage: Option<web::Data<dyn FileStorage>>,
    notifier: Option<web::Data<notification::NotificationHub>>,
    auth_user: AuthenticatedUser,
    view: ValidatedJson<PostMessageView>,
    params: web::Path<ChatPathParams>,
) -> Result<impl Responder, PosteMessageError> {
    let view = view.into_inner();
    let chat_id = params.chat_id;
    let mut tx = begin(&state).await?;
    let role = require_chat_access_in(&mut tx, chat_id, auth_user.id).await?;
    role.require_member()?;
    let posted = trigger_post_message(
        &mut tx,
        storage.as_ref().map(|storage| storage.get_ref()),
        auth_user.id,
        view,
        chat_id,
        role.is_direct,
    )
    .await?;
    commit(tx).await?;
    // Only once committed: the members read the new message as soon as they get the signal.
    let message_id = posted.result.id();
    sse_state
        .publish(ChatEvent::message_created(
            chat_id,
            auth_user.id,
            message_id,
        ))
        .await;
    if !posted.mentioned.is_empty() {
        sse_state
            .publish(ChatEvent::mentioned(
                chat_id,
                auth_user.id,
                message_id,
                posted.mentioned,
            ))
            .await;
    }
    // The bell of every screen (MAIR-1396), once the message is committed.
    notification::publish(
        notifier.as_ref().map(|hub| hub.get_ref()),
        posted.notifications,
    )
    .await;
    Ok(HttpResponse::Ok().json(posted.result))
}

impl From<AccessDenied> for PosteMessageError {
    fn from(denied: AccessDenied) -> Self {
        match denied {
            AccessDenied::NotFound => PosteMessageError::UnknownChat,
            AccessDenied::DatabaseError => PosteMessageError::DatabaseError,
        }
    }
}

impl From<TagsFailure> for PosteMessageError {
    fn from(failure: TagsFailure) -> Self {
        match failure {
            TagsFailure::Refused(message) => PosteMessageError::RefusedTag(message),
            TagsFailure::DatabaseError => PosteMessageError::DatabaseError,
        }
    }
}

impl From<NotAMember> for PosteMessageError {
    fn from(_: NotAMember) -> Self {
        PosteMessageError::NotAMember
    }
}
