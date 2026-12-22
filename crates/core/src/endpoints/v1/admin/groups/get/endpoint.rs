use crate::database::groups::get_all_groups::GetAllGroupsQueryView;
use crate::endpoints::admin_guard::AdminUser;
use crate::endpoints::db_error;
use crate::endpoints::pagination::PageQuery;
use crate::endpoints::v1::admin::groups::get::view::AdminGetGroupsResultView;
use crate::endpoints::validation::ValidatedQuery;
use actix_web::http::StatusCode;
use actix_web::{get, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::state::AppState;

#[derive(Debug, Clone, PartialEq, Eq)]
enum AdminGetGroupsError {
    DatabaseError,
}

impl std::fmt::Display for AdminGetGroupsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
        }
    }
}

impl ResponseError for AdminGetGroupsError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code())
            .content_type("text/plain; charset=utf-8")
            .body(self.to_string())
    }
}

#[utoipa::path(
    get,
    path = "/",
    summary = "List every group (administration)",
    description = "Returns every group of the platform, sorted by name, whether or not the \
                   administrator is a member of it (MAIR-1508). For the groups of the signed-in \
                   user only, see `GET /api/v1/groups/`.\n\n\
                   Reserved to administrators. An administrator then reads, updates or deletes \
                   any of these groups with `/api/v1/groups/{group_id}/`, and manages its members \
                   with `/api/v1/groups/{group_id}/users/`, without being a member.\n\n\
                   Paginated like `GET /api/v1/groups/`: `limit` groups (100 by default, 500 at \
                   most) from `offset`; a page shorter than `limit` is the last one.",
    params(PageQuery),
    responses(
        (
            status = 200,
            description = "Page of the groups of the platform.",
            body = AdminGetGroupsResultView,
            example = json!({
                "groups": [
                    { "id": 7, "owner_id": 5, "name": "Astreinte week-end", "description": null, "color": null, "project_count": 0 },
                    { "id": 3, "owner_id": 2, "name": "Planning department", "description": "Building permit processing", "color": "teal", "project_count": 2 }
                ]
            })
        ),
        (
            status = 400,
            description = "`limit` outside 1 to 500, or `offset` outside 0 to 1000000.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `limit`: must be between 1 and 500")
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
            description = "The user is authenticated but is not an administrator.",
            body = String,
            content_type = "text/plain",
            example = json!("Forbidden: User is not an admin.")
        ),
        (
            status = 500,
            description = "Database error, logged by the server.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Admin - Groups"
)]
#[get("/")]
pub async fn admin_get_groups(
    _: AdminUser,
    state: web::Data<AppState>,
    page: ValidatedQuery<PageQuery>,
) -> Result<impl Responder, AdminGetGroupsError> {
    let groups = state
        .get_smart_db()
        .fetch_all(&GetAllGroupsQueryView::new(page.into_inner()))
        .await
        .map_err(|e| {
            db_error::log("list every group", &e);
            AdminGetGroupsError::DatabaseError
        })?;
    Ok(HttpResponse::Ok().json(AdminGetGroupsResultView::from(groups)))
}
