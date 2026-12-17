use actix_web::http::StatusCode;
use actix_web::{post, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::database::db_interface::id_from_sql;
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::smart_db::SmartTransaction;
use mairie360_api_lib::state::AppState;

use crate::endpoints::db_error::{classify_db_error, DbFailure};

use crate::database::tasks::create_task::view::{
    CreateTaskQueryView, TaskPriority as DbTaskPriority, TaskStatus, ASSIGNEE_NOT_IN_PROJECT,
    STATUS_NOT_IN_PROJECT,
};
use crate::endpoints::v1::projects::access::{
    begin_write, commit, AccessDenied, Requirement, PROJECT_CLOSED_MESSAGE,
};
use crate::endpoints::v1::projects::project_id::get::view::TaskPriority as ApiTaskPriority;
use crate::endpoints::v1::projects::project_id::tasks::post::view::{
    CreateTaskResultView, CreateTaskView,
};
use crate::endpoints::v1::projects::project_id::ProjectPathParams;
use crate::endpoints::validation::ValidatedJson;

#[derive(Debug, Clone, PartialEq)]
pub enum CreateTaskError {
    Forbidden,
    /// The project is closed: read-only until a manager reopens it.
    ProjectClosed,
    NotFound,
    DatabaseError,
    BadRequest,
    UnknownAssignee,
    AssigneeNotInProject,
    StatusNotInProject,
    /// The start date is after the due date (MAIR-1087, database `CHECK`).
    DatesOutOfOrder,
}

impl std::fmt::Display for CreateTaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateTaskError::Forbidden => write!(f, "Forbidden."),
            CreateTaskError::ProjectClosed => f.write_str(PROJECT_CLOSED_MESSAGE),
            CreateTaskError::NotFound => write!(f, "Not found."),
            CreateTaskError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            CreateTaskError::UnknownAssignee => write!(f, "`assigned_to` does not match any user."),
            CreateTaskError::AssigneeNotInProject => {
                write!(f, "`assigned_to` is not a member of the project.")
            }
            CreateTaskError::StatusNotInProject => {
                write!(f, "`status_id` is not a status of the project.")
            }
            CreateTaskError::BadRequest => {
                write!(f, "Bad request.")
            }
            CreateTaskError::DatesOutOfOrder => {
                write!(f, "Invalid `start_date`: must be at or before `due_date`")
            }
        }
    }
}

impl ResponseError for CreateTaskError {
    fn status_code(&self) -> StatusCode {
        match self {
            CreateTaskError::Forbidden => StatusCode::FORBIDDEN,
            CreateTaskError::ProjectClosed => StatusCode::CONFLICT,
            CreateTaskError::NotFound => StatusCode::NOT_FOUND,
            CreateTaskError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            CreateTaskError::UnknownAssignee => StatusCode::BAD_REQUEST,
            CreateTaskError::AssigneeNotInProject => StatusCode::BAD_REQUEST,
            CreateTaskError::StatusNotInProject => StatusCode::BAD_REQUEST,
            CreateTaskError::BadRequest | CreateTaskError::DatesOutOfOrder => {
                StatusCode::BAD_REQUEST
            }
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

async fn trigger_create_task(
    tx: &mut SmartTransaction,
    user_id: u64,
    project_id: u64,
    view: CreateTaskView,
) -> Result<(CreateTaskResultView, notification::Emitted), CreateTaskError> {
    let name = view.name().to_string();

    // Optional status and priority: defaults of the table (todo, medium).
    let status = view
        .status()
        .map(|status| status.to_string().into())
        .unwrap_or(TaskStatus::Todo);
    let priority = match view.priority() {
        Some(ApiTaskPriority::Urgent) => DbTaskPriority::High,
        Some(priority) => priority.to_string().into(),
        None => DbTaskPriority::Medium,
    };
    if status == TaskStatus::Error || priority == DbTaskPriority::Error {
        return Err(CreateTaskError::BadRequest);
    }
    let description = view
        .description()
        .as_deref()
        .unwrap_or_default()
        .to_string();
    let query_view = CreateTaskQueryView::new(
        project_id,
        user_id,
        &name,
        &description,
        status,
        priority,
        *view.due_date(),
        *view.assigned_to(),
        view.fields(),
    )
    .with_status_id(view.status_id())
    .with_start_date(view.start_date());
    let result: i32 = tx.fetch_scalar::<i32, _>(&query_view).await.map_err(|e| {
        match classify_db_error("projects/project_id/tasks/post", &e) {
            DbFailure::InvalidReference => CreateTaskError::UnknownAssignee,
            DbFailure::CheckViolation => CreateTaskError::DatesOutOfOrder,
            _ => CreateTaskError::DatabaseError,
        }
    })?;

    if result == STATUS_NOT_IN_PROJECT {
        return Err(CreateTaskError::StatusNotInProject);
    }
    if result == ASSIGNEE_NOT_IN_PROJECT {
        return Err(CreateTaskError::AssigneeNotInProject);
    }

    let task_id = id_from_sql(result);
    // The assignee learns it on every screen (MAIR-1396), unless they assigned it to themselves.
    let notified = match view.assigned_to() {
        Some(assignee) => notification::emit(
            tx,
            &notification::NotificationInput::task_assigned(
                *assignee, user_id, project_id, task_id, &name,
            ),
        )
        .await
        .map_err(|e| {
            classify_db_error("projects/project_id/tasks/post notification", &e);
            CreateTaskError::DatabaseError
        })?,
        None => notification::Emitted::default(),
    };

    Ok((
        CreateTaskResultView {
            task_id,
            name,
            description,
        },
        notified,
    ))
}

#[utoipa::path(
    post,
    params(
        ProjectPathParams,
    ),
    path = "",
    summary = "Create a task",
    description = "Adds a task to the project. Reserved to the project managers: an agent merely \
                   assigned to other tasks cannot create one.\n\n\
                   `status` and `priority` are optional and take their default value when absent. \
                   `status_id` picks one of the project's statuses (`GET …/statuses/`, MAIR-566) \
                   and sets the category; without it the task takes the first status of the \
                   `status` category. \
                   `description` is optional (empty string when absent). `fields` carries the \
                   custom fields of the project and must be present, even as an empty array.\n\n\
                   `assigned_to` must be the owner or a member of the project (add them with \
                   `POST …/users/` first), otherwise the task would be invisible to its \
                   assignee.\n\n\
                   The creation is logged as a `task_created` history entry signed by the caller \
                   (see `GET …/tasks/{task_id}/collaboration`).",
    responses(
        (
            status = 200,
            description = "Task created.",
            body = CreateTaskResultView,
            example = json!({
                "task_id": 77,
                "name": "Consult the residents",
                "description": "Public meeting to organise before 15 October"
            })
        ),
        (
            status = 400,
            description = "A URL segment is not an integer, malformed JSON body, `status_id` that is not a status of the project, `assigned_to` that does not match any user or is neither the owner nor a member of the project, or a field breaking its rules: `name` 1 to 255 characters, not blank, no control character; `description` at most 5000 characters, no control character other than line breaks and tabs; each `fields[].label` 1 to 255 characters (same rules as `name`) and each `fields_options[].option` string free of control characters other than line breaks and tabs; `due_date` and `start_date` a date (`YYYY-MM-DD`) or an RFC 3339 date-time, `start_date` at or before `due_date` (MAIR-1087).",
            body = String,
            content_type = "text/plain",
            example = json!("`assigned_to` is not a member of the project.")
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
            description = "Project visible to the caller, but insufficient rights for this operation.",
            body = String,
            content_type = "text/plain",
            example = json!("Forbidden.")
        ),
        (
            status = 404,
            description = "Unknown project, or project not visible to the caller — both cases are deliberately indistinguishable.",
            body = String,
            content_type = "text/plain",
            example = json!("Not found.")
        ),
        (
            status = 409,
            description = "The caller may write, but the project is closed (`Completed`): it is read-only until a manager reopens it.",
            body = String,
            content_type = "text/plain",
            example = json!("Project is closed.")
        ),
        (
            status = 500,
            description = "Database error.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    request_body(
        content = CreateTaskView,
        description = "Definition of the task. `fields` is required, even empty.",
        example = json!({
            "name": "Consult the residents",
            "description": "Public meeting to organise before 15 October",
            "due_date": "2026-10-15",
            "start_date": "2026-10-01",
            "status": "Todo",
            "priority": "High",
            "assigned_to": 42,
            "fields": []
        })
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Tasks",
)]
#[post("/")]
pub async fn create_task(
    state: web::Data<AppState>,
    notifier: Option<web::Data<notification::NotificationHub>>,
    auth_user: AuthenticatedUser,
    view: ValidatedJson<CreateTaskView>,
    params: web::Path<ProjectPathParams>,
) -> Result<impl Responder, CreateTaskError> {
    let (mut tx, _) = begin_write(
        &state,
        auth_user.id,
        params.project_id(),
        None,
        Requirement::ManageProject,
    )
    .await?;
    let view = view.into_inner();
    let (result, notified) =
        trigger_create_task(&mut tx, auth_user.id, params.project_id, view).await?;
    commit(tx, "projects/project_id/tasks/post").await?;
    notification::publish(notifier.as_ref().map(|hub| hub.get_ref()), notified).await;
    Ok(HttpResponse::Ok().json(result))
}

impl From<AccessDenied> for CreateTaskError {
    fn from(denied: AccessDenied) -> Self {
        match denied {
            AccessDenied::NotFound => CreateTaskError::NotFound,
            AccessDenied::Forbidden => CreateTaskError::Forbidden,
            AccessDenied::Closed => CreateTaskError::ProjectClosed,
            AccessDenied::DatabaseError => CreateTaskError::DatabaseError,
        }
    }
}
