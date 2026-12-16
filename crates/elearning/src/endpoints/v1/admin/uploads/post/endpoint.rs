use std::collections::BTreeMap;

use actix_web::http::StatusCode;
use actix_web::{post, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AdminUser;

use crate::endpoints::v1::admin::uploads::key::{new_key, rule_for, safe_file_name};
use crate::endpoints::v1::admin::uploads::post::view::{UploadBody, UploadView};
use crate::endpoints::validation::ValidatedJson;
use crate::storage::FileStorage;

#[derive(Debug, Clone, PartialEq)]
pub enum CreateUploadError {
    StorageError,
}

impl std::fmt::Display for CreateUploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateUploadError::StorageError => {
                write!(f, "An error occurred while accessing the file storage.")
            }
        }
    }
}

impl ResponseError for CreateUploadError {
    fn status_code(&self) -> StatusCode {
        match self {
            CreateUploadError::StorageError => StatusCode::BAD_GATEWAY,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

/// Signs the upload of `body` under a new key. Nothing is written: the key only becomes a content
/// once a formation names it, after the file was sent.
pub async fn trigger_create_upload(
    storage: &dyn FileStorage,
    body: &UploadBody,
) -> Result<UploadView, CreateUploadError> {
    // Both checked by `UploadBody::validate`.
    let (Some(rule), Some(file_name)) = (rule_for(body.file_type), safe_file_name(&body.file_name))
    else {
        return Err(CreateUploadError::StorageError);
    };
    let upload_key = new_key(body.file_type, &file_name);
    let upload_url = storage
        .presigned_upload_url(&upload_key, rule.content_type, body.size_bytes)
        .await
        .map_err(|error| {
            tracing::error!(context = "trigger_create_upload", "{error}");
            CreateUploadError::StorageError
        })?;
    Ok(UploadView {
        upload_key,
        upload_url,
        method: "PUT".to_string(),
        headers: BTreeMap::from([("Content-Type".to_string(), rule.content_type.to_string())]),
        expires_in_seconds: storage.presign_ttl_secs(),
        file_name,
    })
}

#[utoipa::path(
    post,
    path = "",
    summary = "Sign the upload of a course file",
    description = "Gives the URL an administrator's browser sends the file of a new `pdf` or \
                   `video` content to (presigned `PUT`, valid `expires_in_seconds`, only with the \
                   `Content-Type` of `headers` and a body of exactly `size_bytes`). Once the file \
                   is sent, create or replace the formation with the content's `upload_key`: the \
                   API then checks that the file exists in the storage. Nothing is written by this \
                   call.\n\n\
                   Limits: a `pdf` is `application/pdf` of 50 MiB at most, a `video` is `video/mp4` \
                   of 500 MiB at most.\n\n\
                   Admin only: a caller without the Admin role gets `403`.",
    request_body(
        content = UploadBody,
        description = "The file about to be uploaded.",
        example = json!({
            "file_type": "pdf",
            "file_name": "gdpr-guide.pdf",
            "content_type": "application/pdf",
            "size_bytes": 482_133
        })
    ),
    responses(
        (
            status = 201,
            description = "Upload signed.",
            body = UploadView
        ),
        (
            status = 400,
            description = "Malformed body or invalid field (named in the answer): a type other than `pdf` / `video`, an empty file name, another MIME type than the one of the type, a size of 0 or above the limit.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `size_bytes`: must be between 1 and 52428800 for a pdf")
        ),
        (
            status = 401,
            description = "`Authorization` header missing, or JWT invalid or expired.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 403,
            description = "The caller is authenticated but is not an admin (checked by `AdminMiddleware`, and by the `AdminUser` extractor of the handler).",
            body = String,
            content_type = "text/plain",
            example = json!("Forbidden: User is not an admin.")
        ),
        (
            status = 429,
            description = "The caller exceeded their request quota (per user, `RATE_LIMIT_PER_SECOND` / `RATE_LIMIT_BURST`). `Retry-After` gives the seconds to wait.",
            body = String,
            content_type = "text/plain",
            example = json!("Too many requests, retry in 1 s.")
        ),
        (
            status = 502,
            description = "The file storage could not sign the upload.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the file storage.")
        ),
    ),
    tag = "Admin - Formations",
    security(
        ("jwt" = [])
    )
)]
#[post("/")]
pub async fn create_upload(
    storage: web::Data<dyn FileStorage>,
    _: AdminUser,
    body: ValidatedJson<UploadBody>,
) -> Result<impl Responder, CreateUploadError> {
    let upload = trigger_create_upload(storage.get_ref(), &body.into_inner()).await?;
    Ok(HttpResponse::Created().json(upload))
}
