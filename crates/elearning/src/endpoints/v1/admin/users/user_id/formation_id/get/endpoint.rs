use actix_web::http::StatusCode;
use actix_web::{get, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::database::db_interface::id_from_sql;
use mairie360_api_lib::security::AdminUser;
use mairie360_api_lib::state::AppState;

use crate::database::admin::users::get_user_formation::view::{
    GetUserFormationQueryView, UserFormationModuleRow, UserModuleContentRow,
};
use crate::database::formations::does_course_exist::view::DoesCourseExistQueryView;
use crate::endpoints::v1::admin::users::user_id::formation_id::get::view::GetUserFormation;
use crate::endpoints::v1::admin::users::user_id::formation_id::AdminUserFormationIdParams;
use crate::endpoints::v1::admin::users::{UsersFormationModule, UsersModuleContent};
use crate::endpoints::v1::admin::AdminUserDetailsQuery;
use crate::error::log_error;

fn map_content(row: UserModuleContentRow) -> UsersModuleContent {
    UsersModuleContent::new(
        id_from_sql(row.id()),
        row.file_name(),
        row.file_type(),
        None,
    )
}

fn map_module(row: UserFormationModuleRow) -> UsersFormationModule {
    UsersFormationModule::new(
        id_from_sql(row.id()),
        row.name(),
        row.description().unwrap_or_default(),
        row.content().iter().cloned().map(map_content).collect(),
        row.is_completed(),
        row.completed_at().map(|dt| dt.and_utc()),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub enum GetUserFormationError {
    DatabaseError,
    UnknowModule,
}

impl std::fmt::Display for GetUserFormationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GetUserFormationError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            GetUserFormationError::UnknowModule => {
                write!(f, "Module not found.")
            }
        }
    }
}

impl ResponseError for GetUserFormationError {
    fn status_code(&self) -> StatusCode {
        match self {
            GetUserFormationError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            GetUserFormationError::UnknowModule => StatusCode::NOT_FOUND,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

async fn trigger_get_user_formation(
    state: web::Data<AppState>,
    formation_id: u64,
    user_id: u64,
    details: bool,
) -> Result<GetUserFormation, GetUserFormationError> {
    let smart_db = state.get_smart_db();

    let exists_view = DoesCourseExistQueryView::new(formation_id);
    let exists: bool = smart_db
        .fetch_scalar(&exists_view)
        .await
        .map_err(log_error(
            "trigger_get_user_formation",
            GetUserFormationError::DatabaseError,
        ))?;
    if !exists {
        return Err(GetUserFormationError::UnknowModule);
    }

    let view = GetUserFormationQueryView::new(formation_id, user_id, details);
    let rows: Vec<UserFormationModuleRow> = smart_db.fetch_all(&view).await.map_err(log_error(
        "trigger_get_user_formation",
        GetUserFormationError::DatabaseError,
    ))?;

    let modules = rows.into_iter().map(map_module).collect();

    Ok(GetUserFormation { modules })
}

#[utoipa::path(
    get,
    params(AdminUserDetailsQuery, AdminUserFormationIdParams),
    path = "/",
    summary = "Read the progress of an agent on a formation",
    description = "Returns the modules of a formation with, for each one, whether the targeted \
                   agent completed it and when. Finest view of the follow-up: it goes \
                   down to the date each attachment was viewed.\n\n\
                   `completed_at` and `finished_at` are `null` until the item is \
                   completed.\n\n\
                   Admin only: a caller without the Admin role gets `403`.",
    responses(
        (
            status = 200,
            description = "Modules of the formation and the agent's progress on each.",
            body = GetUserFormation,
            example = json!({
                "modules": [
                    {
                        "id": 11,
                        "name": "The principles of the GDPR",
                        "description": "Lawfulness, minimisation, retention period",
                        "content": [
                            { "id": 31, "file_name": "rgpd-principes.pdf", "file_type": "pdf", "finished_at": "2026-09-03T14:22:00Z" }
                        ],
                        "is_completed": true,
                        "completed_at": "2026-09-03T14:25:00Z"
                    }
                ]
            })
        ),
        (
            status = 400,
            description = "A URL segment is not an integer, or the JSON body is malformed.",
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
            description = "The caller is authenticated but is not an admin (checked by `AdminMiddleware`, and by the `AdminUser` extractor of the handler).",
            body = String,
            content_type = "text/plain",
            example = json!("Forbidden: User is not an admin.")
        ),
        (
            status = 404,
            description = "No module found for this agent / formation pair.",
            body = String,
            content_type = "text/plain",
            example = json!("Module not found.")
        ),
        (
            status = 500,
            description = "Database error.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    tag = "Admin - Users",
    security(
        ("jwt" = [])
    )
)]
#[get("/")]
pub async fn get_user_formation(
    state: web::Data<AppState>,
    _: AdminUser,
    params: web::Path<AdminUserFormationIdParams>,
    query: web::Query<AdminUserDetailsQuery>,
) -> Result<impl Responder, GetUserFormationError> {
    let module =
        trigger_get_user_formation(state, params.formation_id, params.user_id, query.details())
            .await?;
    Ok(HttpResponse::Ok().json(module))
}
