use crate::database::roles::change_role::ChangeRoleQueryView;
use crate::database::roles::is_rename_forbidden::IsRenameForbiddenQueryView;
use crate::database::roles::lock_role::LockRoleQueryView;
use crate::database::roles::set_role_modules::SetRoleModulesQueryView;
use crate::endpoints::admin_guard::AdminUser;
use crate::endpoints::v1::admin::roles::view::RoleWriteView;

use crate::endpoints::validation::ValidatedJson;
use actix_web::http::StatusCode;
use actix_web::{put, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::database::error::DbError;
use mairie360_api_lib::error::ApiLibError;
use mairie360_api_lib::state::AppState;

#[derive(Debug, Clone, PartialEq)]
enum PutError {
    /// MAIR-916: the `Admin` role always opens the Administration module.
    ProtectedModule,
    NotFound,
    Duplicate,
    ProtectedName,
    ProtectedFlag,
    DatabaseError,
}

impl std::fmt::Display for PutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            Self::ProtectedModule => {
                write!(f, "The Admin role always opens the Administration module.")
            }
            Self::NotFound => {
                write!(f, "The requested resource was not found.")
            }
            Self::Duplicate => {
                write!(f, "A role with this name already exists.")
            }
            Self::ProtectedName => {
                write!(f, "System roles cannot be renamed.")
            }
            Self::ProtectedFlag => {
                write!(
                    f,
                    "System roles stay protected: can_be_deleted cannot be changed."
                )
            }
        }
    }
}

impl ResponseError for PutError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Duplicate => StatusCode::CONFLICT,
            Self::ProtectedName | Self::ProtectedFlag | Self::ProtectedModule => {
                StatusCode::FORBIDDEN
            }
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code())
            .content_type("text/plain; charset=utf-8")
            .body(self.to_string())
    }
}

/// Checks and writes the role in one transaction, the role locked from the first read
/// (MAIR-420): a concurrent write cannot slip between the checks and this one.
async fn put_role(
    id: u64,
    payload: RoleWriteView,
    state: web::Data<AppState>,
) -> Result<(), PutError> {
    let database_error = |e: ApiLibError| match e {
        ApiLibError::Database(DbError::UniqueViolation(_)) => PutError::Duplicate,
        e => {
            tracing::error!("Put role DB Error: {e}");
            PutError::DatabaseError
        }
    };
    let mut tx = state.get_smart_db().begin().await.map_err(database_error)?;
    let role: Vec<bool> = tx
        .fetch_all(&LockRoleQueryView::new(id))
        .await
        .map_err(database_error)?;
    if role.is_empty() {
        return Err(PutError::NotFound);
    }
    // MAIR-678: a system role (`can_be_deleted = false`, e.g. `Admin`) stays one, see PATCH.
    let is_system_role = !role[0];
    if is_system_role && payload.can_be_deleted() == Some(true) {
        return Err(PutError::ProtectedFlag);
    }
    if let Some(name) = Some(payload.name()) {
        // Checked here: the `protect_role_names` trigger would otherwise abort the update (500).
        let forbidden: bool = tx
            .fetch_scalar(&IsRenameForbiddenQueryView::new(id, name))
            .await
            .map_err(database_error)?;
        if forbidden {
            return Err(PutError::ProtectedName);
        }
    }
    tx.execute(&ChangeRoleQueryView::new(
        id,
        payload.name(),
        payload.description(),
        payload.can_be_deleted(),
    ))
    .await
    .map_err(database_error)?;
    if let Some(modules) = payload.modules() {
        write_modules(&mut tx, id, modules).await?;
    }
    tx.commit().await.map_err(database_error)
}

/// Writes the modules of the role (MAIR-916); the trigger refusing to take `admin` from the `Admin`
/// role answers `23514`, mapped to `403`.
async fn write_modules(
    tx: &mut mairie360_api_lib::smart_db::SmartTransaction,
    id: u64,
    modules: &[String],
) -> Result<(), PutError> {
    tx.execute(&SetRoleModulesQueryView::for_id(id, modules))
        .await
        .map_err(|e| {
            if crate::endpoints::export_data::sqlstate(&e).as_deref() == Some("23514") {
                PutError::ProtectedModule
            } else {
                tracing::error!("Put role modules DB Error: {e}");
                PutError::DatabaseError
            }
        })?;
    Ok(())
}

#[utoipa::path(
    put,
    path = "/{id}",
    summary = "Replace a role",
    description = "Replaces the name, the description and the deletability of an existing \
                   role entirely. Reserved to administrators.\n\n\
                   Unlike `PATCH`, every field of the body is written: an omitted field \
                   is overwritten with its default value, not kept. For a partial \
                   update, use `PATCH /api/v1/admin/roles/{id}`.\n\n\
                   The response has an empty body; read the role again with `GET /api/v1/admin/roles/`.",
    request_body(
        content = RoleWriteView,
        description = "New full definition of the role.",
        example = json!({
            "name": "agent",
            "description": "Municipal agent allowed to process the files",
            "can_be_deleted": true
        })
    ),
    responses(
        (
            status = 200,
            description = "Role replaced. Empty body.",
        ),
        (
            status = 400,
            description = "Malformed JSON body, missing field, `id` in the path that is not an integer, or a field breaking its rules: `name` 1 to 64 characters, not blank, no control character, not the reserved name `service` (any case); `description` at most 1000 characters, no control character other than line breaks and tabs.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `name`: must be at most 64 characters")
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
            description = "The user is authenticated but is not an administrator (`Forbidden: User is not an admin.`), `name` renames a system role (`can_be_deleted = false`, e.g. `Admin`, `Maire`), whose names are reserved (`System roles cannot be renamed.`), or `can_be_deleted` is `true` on a system role, which would let it be renamed or deleted (`System roles stay protected: can_be_deleted cannot be changed.`, MAIR-678), or `modules` takes `admin` away from the `Admin` role (`The Admin role always opens the Administration module.`, MAIR-916).",
            body = String,
            content_type = "text/plain",
            example = json!("System roles cannot be renamed.")
        ),
        (
            status = 404,
            description = "No role has this id.",
            body = String,
            content_type = "text/plain",
            example = json!("The requested resource was not found.")
        ),
        (
            status = 409,
            description = "`name` is already used by another role.",
            body = String,
            content_type = "text/plain",
            example = json!("A role with this name already exists.")
        ),
        (
            status = 500,
            description = "Database error during the update, for instance a name already taken by another role.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        )
    ),
    params(
        ("id" = u64, Path, description = "Role id. The base roles (1 to 5: Admin, Maire, Responsable, User, Guest) are protected; the roles created afterwards start at 6.", example = 6)
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Admin - Roles"
)]
#[put("/{id}")]
pub async fn admin_put_role(
    _: AdminUser,
    id: web::Path<u64>,
    payload: ValidatedJson<RoleWriteView>,
    state: web::Data<AppState>,
) -> Result<impl Responder, PutError> {
    put_role(id.into_inner(), payload.into_inner(), state).await?;
    Ok(HttpResponse::Ok())
}
