use actix_web::http::StatusCode;
use actix_web::{patch, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::smart_db::SmartTransaction;
use mairie360_api_lib::state::AppState;

use crate::endpoints::db_error::{classify_db_error, DbFailure};

use crate::database::tasks::assignment::view::{TaskAssignment, TaskAssignmentQueryView};
use crate::database::tasks::create_task::view::{
    TaskPriority as DbTaskPriority, TaskStatus as DbTaskStatus,
};
use crate::database::tasks::patch_task::view::{
    PatchTaskQueryView, TaskChanges, TASK_STATUS_NOT_IN_PROJECT, TASK_UPDATED,
};
use crate::endpoints::v1::projects::access::{
    begin_task_write_on_closed, commit, AccessDenied, Requirement, PROJECT_CLOSED_MESSAGE,
};
use crate::endpoints::v1::projects::project_id::get::view::TaskPriority;
use crate::endpoints::v1::projects::project_id::tasks::task_id::patch::view::PatchTaskView;
use crate::endpoints::v1::projects::project_id::tasks::task_id::TaskPathParams;
use crate::endpoints::validation::ValidatedJson;
use mairie360_api_lib::database::db_interface::id_from_sql;

#[derive(Debug, Clone, PartialEq)]
pub enum PatchTaskError {
    Forbidden,
    /// The project is closed: read-only until a manager reopens it.
    ProjectClosed,
    BadRequest,
    NotFound,
    DatabaseError,
    UnknownAssignee,
    AssigneeNotInProject,
    StatusNotInProject,
    /// The start date would be after the due date (MAIR-1087, database `CHECK`).
    DatesOutOfOrder,
}

impl std::fmt::Display for PatchTaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PatchTaskError::Forbidden => write!(f, "Forbidden."),
            PatchTaskError::ProjectClosed => f.write_str(PROJECT_CLOSED_MESSAGE),
            PatchTaskError::BadRequest => write!(f, "Bad request."),
            PatchTaskError::NotFound => write!(f, "Unknown task."),
            PatchTaskError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            PatchTaskError::UnknownAssignee => write!(f, "`assigned_to` does not match any user."),
            PatchTaskError::AssigneeNotInProject => {
                write!(f, "`assigned_to` is not a member of the project.")
            }
            PatchTaskError::StatusNotInProject => {
                write!(f, "`status_id` is not a status of the project.")
            }
            PatchTaskError::DatesOutOfOrder => {
                write!(f, "Invalid `start_date`: must be at or before `due_date`")
            }
        }
    }
}

impl ResponseError for PatchTaskError {
    fn status_code(&self) -> StatusCode {
        match self {
            PatchTaskError::Forbidden => StatusCode::FORBIDDEN,
            PatchTaskError::ProjectClosed => StatusCode::CONFLICT,
            PatchTaskError::BadRequest => StatusCode::BAD_REQUEST,
            PatchTaskError::NotFound => StatusCode::NOT_FOUND,
            PatchTaskError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            PatchTaskError::UnknownAssignee => StatusCode::BAD_REQUEST,
            PatchTaskError::AssigneeNotInProject => StatusCode::BAD_REQUEST,
            PatchTaskError::StatusNotInProject => StatusCode::BAD_REQUEST,
            PatchTaskError::DatesOutOfOrder => StatusCode::BAD_REQUEST,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

async fn trigger_patch_task(
    tx: &mut SmartTransaction,
    project_id: u64,
    task_id: u64,
    user_id: u64,
    view: PatchTaskView,
) -> Result<notification::Emitted, PatchTaskError> {
    if view
        .name
        .as_deref()
        .is_some_and(|name| name.trim().is_empty())
    {
        return Err(PatchTaskError::BadRequest);
    }
    let status = view
        .status
        .map(|status| DbTaskStatus::from(status.to_string()));
    // The database has no "urgent" priority: the highest one is used.
    let priority = view.priority.map(|priority| match priority {
        TaskPriority::Urgent => DbTaskPriority::High,
        priority => DbTaskPriority::from(priority.to_string()),
    });
    if status == Some(DbTaskStatus::Error) || priority == Some(DbTaskPriority::Error) {
        return Err(PatchTaskError::BadRequest);
    }

    // The assignee before the change: only a new one is notified (MAIR-1396).
    let previous = match view.assigned_to {
        Some(Some(_)) => Some(assignment(tx, project_id, task_id).await?),
        _ => None,
    };
    let updated: i32 = tx
        .fetch_scalar(&PatchTaskQueryView::new(
            project_id,
            task_id,
            user_id,
            TaskChanges {
                title: view.name.as_deref().map(str::trim),
                description: view.description.as_deref(),
                status,
                status_id: view.status_id,
                priority,
                due_date: view.due_date,
                start_date: view.start_date,
                assigned_to: view.assigned_to,
                fields: view.fields.as_deref(),
            },
        ))
        .await
        .map_err(
            |e| match classify_db_error("projects/project_id/tasks/task_id/patch", &e) {
                DbFailure::InvalidReference => PatchTaskError::UnknownAssignee,
                // Only one of the two dates was sent and the stored other one is out of order.
                DbFailure::CheckViolation => PatchTaskError::DatesOutOfOrder,
                _ => PatchTaskError::DatabaseError,
            },
        )?;

    match (updated, view.assigned_to) {
        (TASK_UPDATED, Some(Some(assignee))) => {
            let was = previous.and_then(|previous| previous.assigned_to);
            if was.map(id_from_sql) == Some(assignee) {
                return Ok(notification::Emitted::default());
            }
            let task = assignment(tx, project_id, task_id).await?;
            notification::emit(
                tx,
                &notification::NotificationInput::task_assigned(
                    assignee,
                    user_id,
                    project_id,
                    task_id,
                    &task.title,
                ),
            )
            .await
            .map_err(|e| {
                classify_db_error("projects/project_id/tasks/task_id/patch notification", &e);
                PatchTaskError::DatabaseError
            })
        }
        (TASK_UPDATED, _) => Ok(notification::Emitted::default()),
        (TASK_STATUS_NOT_IN_PROJECT, _) => Err(PatchTaskError::StatusNotInProject),
        // The task exists (checked by `require_access`): the new assignee was refused.
        (_, Some(Some(_))) => Err(PatchTaskError::AssigneeNotInProject),
        (_, _) => Err(PatchTaskError::NotFound),
    }
}

/// The title and assignee of the task, read in the transaction of the change.
async fn assignment(
    tx: &mut SmartTransaction,
    project_id: u64,
    task_id: u64,
) -> Result<TaskAssignment, PatchTaskError> {
    tx.fetch_one(&TaskAssignmentQueryView::new(project_id, task_id))
        .await
        .map_err(|e| {
            match classify_db_error("projects/project_id/tasks/task_id/patch assignee", &e) {
                DbFailure::NotFound => PatchTaskError::NotFound,
                _ => PatchTaskError::DatabaseError,
            }
        })
}

#[utoipa::path(
    patch,
    path = "",
    summary = "Update a task",
    description = "Partially updates a task: an absent field is left unchanged.\n\n\
                   Two levels of rights apply. A **project manager** can change everything. An \
                   **agent assigned to the task** can only change its status (`status` and/or \
                   `status_id`): if the body touches anything else, the answer is `403`.\n\n\
                   `status_id` moves the task to one of its project's statuses (`GET …/statuses/`, \
                   MAIR-566), whose category becomes its `status`; `status` alone moves it to the \
                   first status of that category, unless it already is in it.\n\n\
                   `assigned_to` tells absence from `null`: omitting it keeps the assignee, \
                   sending `null` removes it. A new assignee must be the owner or a member of the \
                   project. `description` replaces the stored description (send `\"\"` to clear \
                   it); `fields` replaces the whole list of custom fields.\n\n\
                   Every change is logged server-side and signed by the caller: one \
                   `status_changed` entry for a status change, one `task_updated` entry listing \
                   the other changed fields (see `GET …/tasks/{task_id}/collaboration`). The \
                   response has an empty body.",
    responses(
        (
            status = 204,
            description = "Task updated. Empty body.",
        ),
        (
            status = 400,
            description = "A URL segment is not an integer, malformed JSON body, `status_id` that is not a status of the project, `assigned_to` that does not match any user or is neither the owner nor a member of the project, or a field breaking its rules: `name` 1 to 255 characters, not blank, no control character; `description` at most 5000 characters, no control character other than line breaks and tabs; each `fields[].label` 1 to 255 characters (same rules as `name`) and each `fields_options[].option` string free of control characters other than line breaks and tabs; `due_date` and `start_date` a date (`YYYY-MM-DD`) or an RFC 3339 date-time, `start_date` at or before `due_date` (the one sent or the stored one, MAIR-1087).",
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
            description = "Insufficient rights on the task, or an assigned agent trying to change something else than the status.",
            body = String,
            content_type = "text/plain",
            example = json!("Forbidden.")
        ),
        (
            status = 404,
            description = "Unknown project or task, or project not visible to the caller.",
            body = String,
            content_type = "text/plain",
            example = json!("Unknown task.")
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
    params(
        TaskPathParams
    ),
    request_body(
        content = PatchTaskView,
        description = "Fields to change. All optional.",
        example = json!({ "status": "Completed" })
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Tasks",
)]
#[patch("/")]
pub async fn patch_task(
    state: web::Data<AppState>,
    notifier: Option<web::Data<notification::NotificationHub>>,
    auth_user: AuthenticatedUser,
    params: web::Path<TaskPathParams>,
    view: ValidatedJson<PatchTaskView>,
) -> Result<impl Responder, PatchTaskError> {
    let view = view.into_inner();
    let (mut tx, access) = begin_task_write_on_closed(
        &state,
        auth_user.id,
        params.project_id(),
        params.task_id(),
        Requirement::ActOnTask,
    )
    .await?;
    // An assigned agent who does not manage the project may only change the status of their task;
    // that `403` comes before the closed project's `409`.
    if !access.can_manage() && !view.only_changes_status() {
        return Err(PatchTaskError::Forbidden);
    }
    if access.closed {
        return Err(PatchTaskError::ProjectClosed);
    }
    let notified = trigger_patch_task(
        &mut tx,
        params.project_id(),
        params.task_id(),
        auth_user.id,
        view,
    )
    .await?;
    commit(tx, "projects/project_id/tasks/task_id/patch").await?;
    notification::publish(notifier.as_ref().map(|hub| hub.get_ref()), notified).await;
    Ok(HttpResponse::NoContent().finish())
}

impl From<AccessDenied> for PatchTaskError {
    fn from(denied: AccessDenied) -> Self {
        match denied {
            AccessDenied::NotFound => PatchTaskError::NotFound,
            AccessDenied::Forbidden => PatchTaskError::Forbidden,
            AccessDenied::Closed => PatchTaskError::ProjectClosed,
            AccessDenied::DatabaseError => PatchTaskError::DatabaseError,
        }
    }
}
