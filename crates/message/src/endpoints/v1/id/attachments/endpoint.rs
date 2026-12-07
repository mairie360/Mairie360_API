use std::collections::BTreeMap;

use actix_web::http::StatusCode;
use actix_web::{get, post, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;
use object_storage::FileStorage;

use crate::database::chats::attachments::view::{
    SentAttachment, SentAttachmentQueryView, SignAttachmentQueryView,
};
use crate::database::ids::bigint_from_sql;
use crate::endpoints::error::{classify, unexpected, DbFailure};
use crate::endpoints::v1::id::access::{
    begin, commit, require_chat_access, require_chat_access_in, AccessDenied, NotAMember,
    NOT_A_MEMBER_MESSAGE,
};
use crate::endpoints::v1::id::attachments::rules::new_key;
use crate::endpoints::v1::id::attachments::view::{
    AttachmentDownloadView, AttachmentPathParams, AttachmentUploadView, SignAttachmentView,
};
use crate::endpoints::v1::id::ChatPathParams;
use crate::endpoints::validation::ValidatedJson;

/// Body of the `503` answered when the API runs without object storage.
pub const NO_STORAGE_MESSAGE: &str =
    "Attachments are not available: no file storage is configured.";

#[derive(Debug, Clone, PartialEq)]
pub enum AttachmentError {
    DatabaseError,
    UnknownChat,
    UnknownAttachment,
    NotAMember,
    /// The API runs without object storage.
    NoStorage,
    /// The object storage refused to sign.
    StorageError,
}

impl std::fmt::Display for AttachmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttachmentError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            AttachmentError::UnknownChat => write!(f, "Unknown chat."),
            AttachmentError::UnknownAttachment => write!(f, "Unknown attachment."),
            AttachmentError::NotAMember => f.write_str(NOT_A_MEMBER_MESSAGE),
            AttachmentError::NoStorage => f.write_str(NO_STORAGE_MESSAGE),
            AttachmentError::StorageError => {
                write!(f, "An error occurred while accessing the file storage.")
            }
        }
    }
}

impl ResponseError for AttachmentError {
    fn status_code(&self) -> StatusCode {
        match self {
            AttachmentError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            AttachmentError::UnknownChat | AttachmentError::UnknownAttachment => {
                StatusCode::NOT_FOUND
            }
            AttachmentError::NotAMember => StatusCode::FORBIDDEN,
            AttachmentError::NoStorage => StatusCode::SERVICE_UNAVAILABLE,
            AttachmentError::StorageError => StatusCode::BAD_GATEWAY,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

impl From<AccessDenied> for AttachmentError {
    fn from(denied: AccessDenied) -> Self {
        match denied {
            AccessDenied::NotFound => AttachmentError::UnknownChat,
            AccessDenied::DatabaseError => AttachmentError::DatabaseError,
        }
    }
}

impl From<NotAMember> for AttachmentError {
    fn from(_: NotAMember) -> Self {
        AttachmentError::NotAMember
    }
}

fn storage_of(
    storage: Option<web::Data<dyn FileStorage>>,
) -> Result<web::Data<dyn FileStorage>, AttachmentError> {
    storage.ok_or(AttachmentError::NoStorage)
}

/// Signs the upload of `view` for member `user_id` of chat `chat_id` and records it as a pending
/// attachment of the chat.
pub async fn trigger_sign_attachment(
    state: &web::Data<AppState>,
    storage: &dyn FileStorage,
    chat_id: u64,
    user_id: u64,
    view: &SignAttachmentView,
) -> Result<AttachmentUploadView, AttachmentError> {
    let key = new_key(chat_id);
    // Signing is local (no request to the bucket): done before the transaction.
    let upload_url = storage
        .presigned_upload_url(&key, &view.content_type, view.size_bytes)
        .await
        .map_err(|error| {
            tracing::error!(context = "trigger_sign_attachment", "{error}");
            AttachmentError::StorageError
        })?;
    let mut tx = begin(state).await?;
    require_chat_access_in(&mut tx, chat_id, user_id)
        .await?
        .require_member()?;
    let id = tx
        .fetch_scalar::<i64, _>(&SignAttachmentQueryView::new(
            chat_id,
            user_id,
            &key,
            view.file_name.trim(),
            &view.content_type,
            view.size_bytes,
        ))
        .await
        .map_err(|e| {
            unexpected("sign attachment", e);
            AttachmentError::DatabaseError
        })?;
    commit(tx).await?;
    Ok(AttachmentUploadView {
        id: bigint_from_sql(id),
        upload_url,
        method: "PUT".to_string(),
        headers: BTreeMap::from([("Content-Type".to_string(), view.content_type.clone())]),
        expires_in_seconds: storage.presign_ttl_secs(),
    })
}

#[utoipa::path(
    post,
    params(ChatPathParams),
    path = "",
    summary = "Sign the upload of an attachment",
    description = "Gives the URL a member's browser sends a file to (presigned `PUT`, valid \
                   `expires_in_seconds`, only with the `Content-Type` of `headers` and a body of \
                   exactly `size_bytes`), and the `id` of the attachment. Once the file is sent, \
                   post the message with that id in `attachment_ids`: the API then checks that the \
                   file is in the storage. Until then the attachment is pending and nobody sees it.\n\n\
                   Limits: 25 MiB; an office document (Word, Excel, PowerPoint, OpenDocument), a PDF, \
                   a PNG / JPEG / GIF / WebP image, plain text, CSV or a zip archive.\n\n\
                   Only the members of the chat may attach files. An administrator who is not a \
                   member gets `403`; anyone else gets the same `404` as for an unknown chat.",
    request_body(
        content = SignAttachmentView,
        example = json!({ "file_name": "Compte rendu.pdf", "content_type": "application/pdf", "size_bytes": 245_760 })
    ),
    responses(
        (status = 200, description = "Upload signed.", body = AttachmentUploadView),
        (status = 400, description = "Malformed JSON body, `chat_id` not an integer, or `file_name`, `content_type` or `size_bytes` out of their bounds.", body = String, content_type = "text/plain", example = json!("Invalid `size_bytes`: must be between 1 and 26214400")),
        (status = 401, description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.", body = String, content_type = "text/plain", example = json!("Jeton expiré")),
        (status = 403, description = "The caller is an administrator who is not a member of the chat.", body = String, content_type = "text/plain", example = json!("Administrators may only read and moderate a chat they are not a member of.")),
        (status = 404, description = "No chat matches `chat_id`, or the caller is neither one of its members nor an administrator.", body = String, content_type = "text/plain", example = json!("Unknown chat.")),
        (status = 500, description = "Database error.", body = String, content_type = "text/plain", example = json!("An error occurred while accessing the database.")),
        (status = 502, description = "The file storage could not sign the upload.", body = String, content_type = "text/plain", example = json!("An error occurred while accessing the file storage.")),
        (status = 503, description = "The API runs without file storage.", body = String, content_type = "text/plain", example = json!("Attachments are not available: no file storage is configured.")),
    ),
    security(("jwt" = [])),
    tag = "Attachments",
)]
#[post("/")]
pub async fn sign_attachment(
    state: web::Data<AppState>,
    storage: Option<web::Data<dyn FileStorage>>,
    user: AuthenticatedUser,
    params: web::Path<ChatPathParams>,
    view: ValidatedJson<SignAttachmentView>,
) -> Result<impl Responder, AttachmentError> {
    // Who may attach is answered before whether attachments are available.
    require_chat_access(&state, params.chat_id(), user.id)
        .await?
        .require_member()?;
    let storage = storage_of(storage)?;
    let upload = trigger_sign_attachment(
        &state,
        storage.get_ref(),
        params.chat_id(),
        user.id,
        &view.into_inner(),
    )
    .await?;
    Ok(HttpResponse::Ok().json(upload))
}

/// The download URL of attachment `attachment_id` of chat `chat_id` for member `user_id`.
pub async fn trigger_download_attachment(
    state: &web::Data<AppState>,
    storage: Option<&dyn FileStorage>,
    chat_id: u64,
    attachment_id: u64,
    user_id: u64,
) -> Result<AttachmentDownloadView, AttachmentError> {
    require_chat_access(state, chat_id, user_id)
        .await?
        .require_member()?;
    let storage = storage.ok_or(AttachmentError::NoStorage)?;
    let attachment: SentAttachment = state
        .get_smart_db()
        .fetch_one(&SentAttachmentQueryView::new(chat_id, attachment_id))
        .await
        .map_err(|e| match classify("read attachment", e) {
            DbFailure::NotFound => AttachmentError::UnknownAttachment,
            _ => AttachmentError::DatabaseError,
        })?;
    let url = storage
        .presigned_download_url(
            &attachment.object_key,
            &attachment.content_type,
            &attachment.file_name,
        )
        .await
        .map_err(|error| {
            tracing::error!(context = "trigger_download_attachment", "{error}");
            AttachmentError::StorageError
        })?;
    Ok(AttachmentDownloadView {
        id: bigint_from_sql(attachment.id),
        url,
        file_name: attachment.file_name,
        content_type: attachment.content_type,
        size_bytes: u64::try_from(attachment.size_bytes).unwrap_or_default(),
        expires_in_seconds: storage.presign_ttl_secs(),
    })
}

#[utoipa::path(
    get,
    params(AttachmentPathParams),
    path = "{attachment_id}/",
    summary = "Download an attachment",
    description = "Gives a presigned `GET` URL (valid `expires_in_seconds`) that downloads a file \
                   attached to a message of the chat, under its name \
                   (`Content-Disposition: attachment`).\n\n\
                   Only the current members of the chat may download its files: an administrator \
                   who is not a member gets `403`, anyone else the same `404` as for an unknown \
                   chat. A pending attachment (no message names it yet), a file of another chat \
                   and a file of a deleted message all answer `404 Unknown attachment.`",
    responses(
        (status = 200, description = "Download URL.", body = AttachmentDownloadView),
        (status = 400, description = "`chat_id` or `attachment_id` not an integer.", body = String, content_type = "text/plain", example = json!("Invalid path parameter")),
        (status = 401, description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.", body = String, content_type = "text/plain", example = json!("Jeton expiré")),
        (status = 403, description = "The caller is an administrator who is not a member of the chat.", body = String, content_type = "text/plain", example = json!("Administrators may only read and moderate a chat they are not a member of.")),
        (status = 404, description = "Unknown chat (or one the caller may not see), or no file of a message of this chat matches `attachment_id`.", body = String, content_type = "text/plain", example = json!("Unknown attachment.")),
        (status = 500, description = "Database error.", body = String, content_type = "text/plain", example = json!("An error occurred while accessing the database.")),
        (status = 502, description = "The file storage could not sign the download.", body = String, content_type = "text/plain", example = json!("An error occurred while accessing the file storage.")),
        (status = 503, description = "The API runs without file storage.", body = String, content_type = "text/plain", example = json!("Attachments are not available: no file storage is configured.")),
    ),
    security(("jwt" = [])),
    tag = "Attachments",
)]
#[get("/{attachment_id}/")]
pub async fn download_attachment(
    state: web::Data<AppState>,
    storage: Option<web::Data<dyn FileStorage>>,
    user: AuthenticatedUser,
    params: web::Path<AttachmentPathParams>,
) -> Result<impl Responder, AttachmentError> {
    let download = trigger_download_attachment(
        &state,
        storage.as_ref().map(|storage| storage.get_ref()),
        params.chat_id,
        params.attachment_id,
        user.id,
    )
    .await?;
    Ok(HttpResponse::Ok().json(download))
}
