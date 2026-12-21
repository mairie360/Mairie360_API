use actix_web::http::StatusCode;
use actix_web::{get, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::database::db_interface::id_from_sql;
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;

use crate::database::formations::get_module_attachments::view::{
    GetModuleAttachmentsQueryView, ModuleAttachmentRow,
};
use crate::endpoints::v1::formations::formation_id::module_id::access::{
    check_module_access, ModuleAccessError,
};
use crate::endpoints::v1::formations::formation_id::module_id::get::view::{
    File, FileType, GetModuleResponseView,
};
use crate::endpoints::v1::formations::formation_id::module_id::ModuleIdParams;
use crate::error::log_error;

fn map_file(row: ModuleAttachmentRow) -> File {
    // A content without a file (`quiz`, `other`, `link`) is listed under its title.
    // `file_url` (the S3 object key) is deliberately not exposed here: clients
    // fetch a viewable URL for a single file via
    // `GET /v1/formations/{formation_id}/{module_id}/{attachment_id}`.
    File {
        id: id_from_sql(row.id()),
        file_name: row.display_name().to_string(),
        file_type: FileType::from(row.file_type().to_string()),
        file_size_bytes: row.file_size_bytes(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum GetModuleError {
    BadRequest,
    Forbidden,
    NotFound,
    DatabaseError,
}

impl From<ModuleAccessError> for GetModuleError {
    fn from(err: ModuleAccessError) -> Self {
        match err {
            ModuleAccessError::NotEnrolled => GetModuleError::Forbidden,
            ModuleAccessError::ModuleNotFound => GetModuleError::NotFound,
            ModuleAccessError::DatabaseError => GetModuleError::DatabaseError,
        }
    }
}

impl std::fmt::Display for GetModuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GetModuleError::BadRequest => {
                write!(f, "Bad request.")
            }
            GetModuleError::Forbidden => {
                write!(f, "You are not enrolled in this formation.")
            }
            GetModuleError::NotFound => {
                write!(f, "The module was not found in this formation.")
            }
            GetModuleError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
        }
    }
}

impl ResponseError for GetModuleError {
    fn status_code(&self) -> StatusCode {
        match self {
            GetModuleError::BadRequest => StatusCode::BAD_REQUEST,
            GetModuleError::Forbidden => StatusCode::FORBIDDEN,
            GetModuleError::NotFound => StatusCode::NOT_FOUND,
            GetModuleError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

async fn trigger_get_module(
    state: web::Data<AppState>,
    formation_id: u64,
    module_id: u64,
    user_id: u64,
) -> Result<GetModuleResponseView, GetModuleError> {
    check_module_access(state.get_smart_db(), user_id, formation_id, module_id).await?;

    let view = GetModuleAttachmentsQueryView::new(formation_id, module_id);
    let rows: Vec<ModuleAttachmentRow> =
        state
            .get_smart_db()
            .fetch_all(&view)
            .await
            .map_err(log_error(
                "trigger_get_module",
                GetModuleError::DatabaseError,
            ))?;

    let files = rows.into_iter().map(map_file).collect();

    Ok(GetModuleResponseView { files })
}

#[utoipa::path(
    get,
    params(
        ModuleIdParams,
    ),
    path = "",
    summary = "List the attachments of a module",
    description = "Returns the learning files of a module: name, type and size.\n\n\
                   The file contents are **not** returned here: to open one, request a signed \
                   URL from `GET /api/v1/formations/{formation_id}/{module_id}/{attachment_id}/`.\n\n\
                   Only available to a caller enrolled in the formation (`403` otherwise, admins \
                   included: an admin enrols through \
                   `POST /api/v1/admin/elearning/formations/{formation_id}/`). The module must belong to \
                   the formation of the path (`404` otherwise).\n\n\
                   `file_size_bytes` can be `null` for a file whose size was not recorded. A \
                   `file_type` of `Error` flags a type stored in the database that the API cannot \
                   interpret. A content without a file (`quiz`, `other`, `link`) is listed under its title in \
                   `file_name`, with its `file_type` (`Error` for a type the API does not expose), and \
                   has no viewing URL. A module without contents returns an empty `files` list.",
    responses(
        (
            status = 200,
            description = "Attachments of the module.",
            body = GetModuleResponseView,
            example = json!({
                "files": [
                    { "id": 31, "file_name": "rgpd-principes.pdf", "file_type": "Pdf", "file_size_bytes": 482913 },
                    { "id": 32, "file_name": "rgpd-introduction.mp4", "file_type": "Video", "file_size_bytes": null },
                    { "id": 33, "file_name": "Final quiz", "file_type": "Error", "file_size_bytes": null }
                ]
            })
        ),
        (
            status = 400,
            description = "A path segment is not an integer.",
            body = String,
            content_type = "text/plain",
            example = json!("Path deserialize error: can not parse `abc` to a u64")
        ),
        (
            status = 401,
            description = "`Authorization` header missing, or JWT invalid or expired.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 429,
            description = "The caller exceeded their request quota (per user, `RATE_LIMIT_PER_SECOND` / `RATE_LIMIT_BURST`). `Retry-After` gives the seconds to wait.",
            body = String,
            content_type = "text/plain",
            example = json!("Too many requests, retry in 1 s.")
        ),
        (
            status = 403,
            description = "The caller is not enrolled in this formation (or the formation does not exist).",
            body = String,
            content_type = "text/plain",
            example = json!("You are not enrolled in this formation.")
        ),
        (
            status = 404,
            description = "The module does not exist or belongs to another formation.",
            body = String,
            content_type = "text/plain",
            example = json!("The module was not found in this formation.")
        ),
        (
            status = 500,
            description = "Database error.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Formations",
)]
#[get("/")]
pub async fn get_module(
    state: web::Data<AppState>,
    auth_user: AuthenticatedUser,
    params: web::Path<ModuleIdParams>,
) -> Result<impl Responder, GetModuleError> {
    let params = params.into_inner();
    let formation =
        trigger_get_module(state, params.formation_id, params.module_id, auth_user.id).await?;
    Ok(HttpResponse::Ok().json(formation))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mair_1496_a_content_without_file_is_listed_under_its_title() {
        let row: ModuleAttachmentRow = serde_json::from_value(serde_json::json!({
            "id": 7, "file_name": null, "title": "Final quiz", "file_type": "quiz",
            "file_url": null, "file_size_bytes": null
        }))
        .unwrap();
        let file = map_file(row);
        assert_eq!(file.id, 7);
        assert_eq!(file.file_name, "Final quiz");
        assert!(matches!(file.file_type, FileType::Error));
        assert_eq!(file.file_size_bytes, None);
    }
}
