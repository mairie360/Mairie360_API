use crate::database::admin::protection::{
    AuditContextQueryView, HoldsAdminRoleQueryView, ADMIN_PASSWORD_RESET_REASON,
};
use crate::database::admin::reset_password::{
    AdminResetPasswordQueryView, AdminResetPasswordResult,
};
use crate::endpoints::admin_guard::AdminUser;
use crate::endpoints::password_identity::{self, IdentityChanges, IdentityCheckError};
use crate::endpoints::v1::admin::users::id::password::view::{
    AdminResetPasswordView, MAX_PASSWORD_LENGTH, MIN_PASSWORD_LENGTH,
};
use crate::endpoints::validation::ValidatedJson;
use crate::passwords;
use crate::session_revocation::publish_revoked_sessions;
use actix_web::{error::ResponseError, http::StatusCode, patch, web, HttpResponse, Responder};
use mairie360_api_lib::error::ApiLibError;
use mairie360_api_lib::state::AppState;

#[derive(Debug, Clone, PartialEq)]
enum ResetPasswordError {
    InvalidPassword,
    /// The password breaks the identity rule (MAIR-757); the text names it.
    Rejected(String),
    UnknownUser,
    /// The target holds the Admin role: no administrator resets another one.
    AdminTarget,
    DatabaseError,
}

/// Body of the `403` answered when the target of a reset is an administrator.
pub const ADMIN_TARGET_MESSAGE: &str =
    "The account of an administrator cannot be reset by an administrator.";

impl std::fmt::Display for ResetPasswordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPassword => write!(
                f,
                "The password must contain between {MIN_PASSWORD_LENGTH} and {MAX_PASSWORD_LENGTH} characters"
            ),
            Self::Rejected(reason) => f.write_str(reason),
            Self::UnknownUser => write!(f, "Unknown user"),
            Self::AdminTarget => f.write_str(ADMIN_TARGET_MESSAGE),
            Self::DatabaseError => write!(f, "Database error occurred"),
        }
    }
}

impl ResponseError for ResetPasswordError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::InvalidPassword | Self::Rejected(_) => StatusCode::BAD_REQUEST,
            Self::UnknownUser => StatusCode::NOT_FOUND,
            Self::AdminTarget => StatusCode::FORBIDDEN,
            Self::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

fn identity_error(e: IdentityCheckError) -> ResetPasswordError {
    match e {
        IdentityCheckError::Rejected(e) => ResetPasswordError::Rejected(e.to_string()),
        IdentityCheckError::UnknownUser => ResetPasswordError::UnknownUser,
        IdentityCheckError::Database => ResetPasswordError::DatabaseError,
    }
}

async fn reset_password(
    state: web::Data<AppState>,
    admin_id: u64,
    user_id: u64,
    view: AdminResetPasswordView,
) -> Result<(), ResetPasswordError> {
    let length = view.new_password().chars().count();
    if !(MIN_PASSWORD_LENGTH..=MAX_PASSWORD_LENGTH).contains(&length) {
        return Err(ResetPasswordError::InvalidPassword);
    }
    password_identity::check(
        state.get_smart_db(),
        user_id,
        "new_password",
        view.new_password(),
        IdentityChanges::default(),
    )
    .await
    .map_err(identity_error)?;

    let hashed_password = passwords::hash(view.new_password())
        .await
        .map_err(|error| {
            tracing::error!("{error:?}");
            ResetPasswordError::DatabaseError
        })?;

    let database_error = |error: ApiLibError| {
        tracing::error!("{error:?}");
        ResetPasswordError::DatabaseError
    };
    let mut tx = state.get_smart_db().begin().await.map_err(database_error)?;
    // Checked again on the row locked until the commit: a rename committed since the first check
    // cannot end up in the stored password (MAIR-757).
    password_identity::check_in(
        &mut tx,
        user_id,
        "new_password",
        view.new_password(),
        IdentityChanges::default(),
    )
    .await
    .map_err(identity_error)?;
    // Checked inside the transaction of the write, on the role and not on `is_admin()`: a
    // suspended administrator stays protected.
    if tx
        .fetch_scalar::<bool, _>(&HoldsAdminRoleQueryView::new(user_id))
        .await
        .map_err(database_error)?
    {
        return Err(ResetPasswordError::AdminTarget);
    }
    // The audit row the `users` trigger writes names the administrator and the reason.
    tx.execute(&AuditContextQueryView::new(
        admin_id,
        ADMIN_PASSWORD_RESET_REASON,
    ))
    .await
    .map_err(database_error)?;
    let result: AdminResetPasswordResult = tx
        .fetch_one(&AdminResetPasswordQueryView::new(user_id, &hashed_password))
        .await
        .map_err(database_error)?;
    tx.commit().await.map_err(database_error)?;

    if result.updated() {
        // The reset revoked every session of the user: other APIs refuse their JWTs too.
        publish_revoked_sessions(state.get_redis(), result.revoked_sessions()).await;
        tracing::warn!(
            admin_id,
            user_id,
            revoked_sessions = result.revoked_sessions().len(),
            "AUDIT: password reset by an administrator"
        );
        Ok(())
    } else {
        Err(ResetPasswordError::UnknownUser)
    }
}

#[utoipa::path(
    patch,
    path = "password",
    summary = "Reset the password of a user (administration)",
    description = "Gives an account a new password, without going through the reset \
                   e-mail. Used to unblock a user who no longer has access to their \
                   mailbox. Reserved to administrators, and never on the account of an \
                   administrator (`403`, whatever the state of that account): an administrator who \
                   lost their password uses the reset e-mail. Each reset is written in the audit log \
                   of the account with the administrator and the reason, and logged.\n\n\
                   The password must hold 12 to 255 characters, counted in \
                   characters, not in bytes, must not be a commonly used password and must not \
                   contain the account's first name, last name or e-mail address (its local part) (MAIR-757). \
                   The response has an empty body.",
    params(
        ("userId" = u64, Path, description = "Id of the user.", example = 42)
    ),
    request_body(
        content = AdminResetPasswordView,
        description = "New password, 12 to 255 characters, not a commonly used password, not containing the account's first name, last name or e-mail address (its local part).",
        example = json!({ "new_password": "NouveauMotDePasse!123" })
    ),
    responses(
        (
            status = 204,
            description = "Password reset. Empty body.",
        ),
        (
            status = 400,
            description = "Malformed JSON body, or `new_password` shorter than 12 characters, longer than 255 characters, containing a control character, a commonly used password or containing the account's first name, last name or e-mail address (its local part).",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `new_password`: must be at least 12 characters")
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
            description = "The user is authenticated but is not an administrator (`Forbidden: User is not an admin.`), or the target account holds the Admin role (`The account of an administrator cannot be reset by an administrator.`).",
            body = String,
            content_type = "text/plain",
            example = json!("The account of an administrator cannot be reset by an administrator.")
        ),
        (
            status = 404,
            description = "No user has this id.",
            body = String,
            content_type = "text/plain",
            example = json!("Unknown user")
        ),
        (
            status = 500,
            description = "Database error while saving the password.",
            body = String,
            content_type = "text/plain",
            example = json!("Database error occurred")
        )
    ),
    tag = "Admin - Users",
    security(
        ("jwt" = [])
    )
)]
#[patch("/password")]
pub async fn admin_reset_user_password(
    admin: AdminUser,
    state: web::Data<AppState>,
    path: web::Path<u64>,
    view: ValidatedJson<AdminResetPasswordView>,
) -> Result<impl Responder, ResetPasswordError> {
    reset_password(state, admin.id, path.into_inner(), view.into_inner()).await?;

    Ok(HttpResponse::NoContent().finish())
}
