use crate::endpoints::db_error;
use actix_web::http::StatusCode;
use actix_web::{delete, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::database::error::DbError;
use mairie360_api_lib::error::ApiLibError;
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;

use crate::database::groups::delete_group::DeleteGroupQueryView;

/// Constraints refusing the deletion of a group that is still referenced: a course restricts it,
/// an event or a recurrence rule would be left without any owner.
const REFERENCE_CONSTRAINTS: [&str; 3] = [
    "chk_exclusive_member",
    "chk_member_presence",
    "fk_courses_instructor_group",
];

/// The constraint Postgres refused the statement for, if it did.
fn constraint(error: &ApiLibError) -> Option<&str> {
    match error {
        ApiLibError::Database(DbError::Sqlx(sqlx::Error::Database(db_error))) => {
            db_error.constraint()
        }
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum DeleteGroupError {
    Referenced,
    DatabaseError,
}

impl std::fmt::Display for DeleteGroupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Referenced => {
                write!(
                    f,
                    "The group is still referenced by events, recurrences or courses."
                )
            }
            Self::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
        }
    }
}

impl ResponseError for DeleteGroupError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::Referenced => StatusCode::CONFLICT,
            Self::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

async fn trigger_delete_group(state: web::Data<AppState>, id: u64) -> Result<(), DeleteGroupError> {
    let db_view = DeleteGroupQueryView::new(id);
    state.get_smart_db().execute(db_view).await.map_err(|e| {
        if constraint(&e).is_some_and(|name| REFERENCE_CONSTRAINTS.contains(&name)) {
            DeleteGroupError::Referenced
        } else {
            db_error::log("delete group", &e);
            DeleteGroupError::DatabaseError
        }
    })?;

    Ok(())
}

#[utoipa::path(
    delete,
    path = "",
    summary = "Delete a group",
    description = "Deletes a group and the memberships of its members. The user accounts \
                   themselves are untouched.\n\n\
                   Requires the `update` right on the group (owner, `update_all`, or an ACL): \
                   any other caller gets `403` and the group is kept. An unknown group answers \
                   `404` from the rights check.\n\n\
                   A group that still owns an event or a recurrence, or instructs a course, is \
                   kept and answers `409`: hand those over first.",
    params(
        ("group_id" = u64, Path, description = "Id of the group.", example = 3)
    ),
    responses(
        (
            status = 204,
            description = "Group deleted. Empty body.",
        ),
        (
            status = 400,
            description = "`group_id` in the path is not an integer (from the rights check).",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid ID format in URL")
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
            description = "The caller has no `update` right on the group (owner, `update_all` such as administrators, or an ACL), checked by `access_guard_middleware` before the handler runs.",
            body = String,
            content_type = "text/plain",
            example = json!("Insufficient permissions")
        ),
        (
            status = 404,
            description = "No group has this id (`Resource not found`, from the rights check).",
            body = String,
            content_type = "text/plain",
            example = json!("Resource not found")
        ),
        (
            status = 409,
            description = "The group still owns an event or a recurrence rule, or instructs a course. Nothing is deleted.",
            body = String,
            content_type = "text/plain",
            example = json!("The group is still referenced by events, recurrences or courses.")
        ),
        (
            status = 500,
            description = "Database error, logged by the server.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    tag = "Groups",
    security(
        ("jwt" = [])
    )
)]
#[delete("/")]
pub async fn delete_group(
    _: AuthenticatedUser,
    state: web::Data<AppState>,
    id: web::Path<u64>,
) -> Result<impl Responder, DeleteGroupError> {
    trigger_delete_group(state, id.into_inner()).await?;
    Ok(HttpResponse::NoContent().finish())
}
