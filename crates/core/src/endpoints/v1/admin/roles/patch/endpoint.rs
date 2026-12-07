use crate::database::roles::is_rename_forbidden::IsRenameForbiddenQueryView;
use crate::database::roles::lock_role::LockRoleQueryView;
use crate::database::roles::patch_role::PatchRoleQueryView;
use crate::database::roles::set_role_modules::SetRoleModulesQueryView;
use crate::endpoints::admin_guard::AdminUser;
use crate::endpoints::v1::admin::roles::patch::view::PatchView;

use crate::endpoints::validation::ValidatedJson;
use actix_web::http::StatusCode;
use actix_web::{patch, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::database::error::DbError;
use mairie360_api_lib::error::ApiLibError;
use mairie360_api_lib::state::AppState;

#[derive(Debug, Clone, PartialEq)]
enum PatchError {
    /// MAIR-916: the `Admin` role always opens the Administration module.
    ProtectedModule,
    NotFound,
    Duplicate,
    ProtectedName,
    ProtectedFlag,
    DatabaseError,
}

impl std::fmt::Display for PatchError {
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

impl ResponseError for PatchError {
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
async fn patch_role(
    id: u64,
    payload: PatchView,
    state: web::Data<AppState>,
) -> Result<(), PatchError> {
    let database_error = |e: ApiLibError| match e {
        ApiLibError::Database(DbError::UniqueViolation(_)) => PatchError::Duplicate,
        e => {
            tracing::error!("Patch role DB Error: {e}");
            PatchError::DatabaseError
        }
    };
    let mut tx = state.get_smart_db().begin().await.map_err(database_error)?;
    let role: Vec<bool> = tx
        .fetch_all(&LockRoleQueryView::new(id))
        .await
        .map_err(database_error)?;
    if role.is_empty() {
        return Err(PatchError::NotFound);
    }
    // MAIR-678: a system role (`can_be_deleted = false`, e.g. `Admin`) stays one. Unprotecting it
    // would let it be renamed or deleted afterwards, which removes every administrator at once.
    let is_system_role = !role[0];
    if is_system_role && matches!(payload.can_be_deleted(), Some(flag) if flag != Some(false)) {
        return Err(PatchError::ProtectedFlag);
    }
    if let Some(name) = payload.name().as_deref() {
        // Checked here: the `protect_role_names` trigger would otherwise abort the update (500).
        let forbidden: bool = tx
            .fetch_scalar(&IsRenameForbiddenQueryView::new(id, name))
            .await
            .map_err(database_error)?;
        if forbidden {
            return Err(PatchError::ProtectedName);
        }
    }
    let query = PatchRoleQueryView::new(
        id,
        payload.name(),
        payload.description(),
        payload.can_be_deleted(),
    );
    if !query.is_noop() {
        tx.execute(&query).await.map_err(database_error)?;
    }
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
) -> Result<(), PatchError> {
    tx.execute(&SetRoleModulesQueryView::for_id(id, modules))
        .await
        .map_err(|e| {
            if crate::endpoints::export_data::sqlstate(&e).as_deref() == Some("23514") {
                PatchError::ProtectedModule
            } else {
                tracing::error!("Patch role modules DB Error: {e}");
                PatchError::DatabaseError
            }
        })?;
    Ok(())
}

#[utoipa::path(
    patch,
    path = "/{id}",
    summary = "Update a role",
    description = "Partially updates a role: only the fields present in the body are \
                   written, the others stay unchanged. Reserved to administrators.\n\n\
                   An empty body is accepted and writes nothing, but the existence of the \
                   role is checked first: an unknown id answers `404` even with \
                   nothing to update.\n\n\
                   `can_be_deleted`: omitted or `null` keeps the current value. On a system \
                   role (`can_be_deleted = false`) only `false` is accepted (MAIR-678). The \
                   response has an empty body.",
    request_body(
        content = PatchView,
        description = "Fields to update. All optional.",
        example = json!({ "description": "Municipal agent allowed to process the files" })
    ),
    responses(
        (
            status = 200,
            description = "Role updated, or nothing to update. Empty body.",
        ),
        (
            status = 400,
            description = "Malformed JSON body, `id` in the path that is not an integer, or a field present and breaking its rules: `name` 1 to 64 characters, not blank, no control character, not the reserved name `service` (any case); `description` at most 1000 characters, no control character other than line breaks and tabs.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `description`: must be at most 1000 characters")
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
            description = "The user is authenticated but is not an administrator (`Forbidden: User is not an admin.`), `name` renames a system role (`can_be_deleted = false`, e.g. `Admin`, `Maire`), whose names are reserved (`System roles cannot be renamed.`), or `can_be_deleted` is set to `true` on a system role, which would let it be renamed or deleted (`System roles stay protected: can_be_deleted cannot be changed.`, MAIR-678), or `modules` takes `admin` away from the `Admin` role (`The Admin role always opens the Administration module.`, MAIR-916).",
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
#[patch("/{id}")]
pub async fn admin_patch_role(
    _: AdminUser,
    id: web::Path<u64>,
    payload: ValidatedJson<PatchView>,
    state: web::Data<AppState>,
) -> Result<impl Responder, PatchError> {
    patch_role(id.into_inner(), payload.into_inner(), state).await?;
    Ok(HttpResponse::Ok())
}
