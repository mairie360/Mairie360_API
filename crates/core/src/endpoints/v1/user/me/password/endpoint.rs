//! `POST /api/v1/user/me/password`: the signed-in user changes their own password (MAIR-823,
//! Settings "Sécurité" tab).

use crate::auth_client::PasswordCheck;
use crate::database::sessions::revoke_user_sessions::RevokeUserSessionsQueryView;
use crate::database::users::lock_password_change::LockPasswordChangeQueryView;
use crate::database::users::patch_user::PatchUserQueryView;
use crate::endpoints::db_error;
use crate::endpoints::v1::user::me::password::view::ChangePasswordView;
use crate::endpoints::validation::ValidatedJson;
use crate::passwords;
use crate::phone::PhoneChange;
use crate::rate_limit::{too_many_requests_response, user_key, RateLimits};
use crate::session_jwt::current_session_id;
use crate::session_revocation::publish_revoked_sessions;
use actix_web::http::StatusCode;
use actix_web::{post, web, HttpRequest, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::error::ApiLibError;
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;
use uuid::Uuid;

/// Body of the `409`, the same as the authentication API's on its password routes (MAIR-1418):
/// the fronts recognise it by its `password_reused:` prefix.
pub const PASSWORD_REUSED: &str =
    "password_reused: this password was used recently, choose a new one.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangePasswordError {
    /// The new password is the current one or one of the recent ones (MAIR-1418).
    PasswordReused,
    WrongPassword,
    TooManyRequests(u64),
    Database,
}

impl std::fmt::Display for ChangePasswordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PasswordReused => write!(f, "{PASSWORD_REUSED}"),
            Self::WrongPassword => write!(f, "The current password is incorrect."),
            Self::TooManyRequests(_) => write!(f, "Too many requests, please try again later."),
            Self::Database => write!(f, "An error occurred while accessing the database."),
        }
    }
}

impl ResponseError for ChangePasswordError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::PasswordReused => StatusCode::CONFLICT,
            Self::WrongPassword => StatusCode::FORBIDDEN,
            Self::TooManyRequests(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::Database => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        match self {
            Self::TooManyRequests(retry_after) => too_many_requests_response(*retry_after),
            _ => HttpResponse::build(self.status_code()).body(self.to_string()),
        }
    }
}

fn database_error(context: &str, e: &ApiLibError) -> ChangePasswordError {
    db_error::log(context, e);
    ChangePasswordError::Database
}

/// Checks the current password, then writes the new hash and revokes every other session of the
/// user in one transaction (MAIR-420). Returns the revoked sessions, to publish after the commit.
///
/// The transaction locks the account first and holds the lock through the checks (MAIR-1475):
/// two changes of one account run one after the other, and the second one is checked against
/// the password the first one wrote.
async fn change_password(
    state: &AppState,
    checker: &PasswordCheck,
    user_id: u64,
    keep: Option<Uuid>,
    view: &ChangePasswordView,
) -> Result<Vec<Uuid>, ChangePasswordError> {
    let smart_db = state.get_smart_db();
    let mut tx = smart_db
        .begin()
        .await
        .map_err(|e| database_error("change password: begin", &e))?;
    let _: Vec<i32> = tx
        .fetch_all(&LockPasswordChangeQueryView::new(user_id))
        .await
        .map_err(|e| database_error("change password: lock the account", &e))?;
    // The authentication API compares the password with the hash: this API cannot read it. An
    // account without a password answers like a wrong one: it sets its first password through
    // the e-mailed link.
    let valid = checker
        .is_password_of(user_id, view.current_password())
        .await
        .map_err(|e| {
            tracing::error!("Change password: {e}");
            ChangePasswordError::Database
        })?;
    if !valid {
        return Err(ChangePasswordError::WrongPassword);
    }
    // The current password is reused too: no need to ask for it.
    if view.new_password() == view.current_password() {
        return Err(ChangePasswordError::PasswordReused);
    }
    // The history of the passwords is the authentication API's (only its role reads it). An
    // answer that is not a result refuses the change: never read as "not reused".
    let reused = checker
        .is_password_reused(user_id, view.new_password())
        .await
        .map_err(|e| {
            tracing::error!("Change password: {e}");
            ChangePasswordError::Database
        })?;
    if reused {
        return Err(ChangePasswordError::PasswordReused);
    }
    let new_hash = passwords::hash(view.new_password()).await.map_err(|e| {
        tracing::error!("Change password: hashing error: {e}");
        ChangePasswordError::Database
    })?;
    let query = PatchUserQueryView::new(
        user_id,
        None,
        None,
        None,
        &PhoneChange::Keep,
        Some(new_hash.as_str()),
    );
    let revoke = keep.map_or_else(
        || RevokeUserSessionsQueryView::all(user_id),
        |sid| RevokeUserSessionsQueryView::all_but(user_id, sid),
    );
    tx.execute(&query)
        .await
        .map_err(|e| database_error("change password: write the hash", &e))?;
    let revoked: Vec<Uuid> = tx
        .fetch_all(&revoke)
        .await
        .map_err(|e| database_error("change password: revoke the other sessions", &e))?;
    tx.commit()
        .await
        .map_err(|e| database_error("change password: commit", &e))?;
    Ok(revoked)
}

#[utoipa::path(
    post,
    path = "/password",
    operation_id = "change_my_password",
    summary = "Change one's own password",
    description = "Replaces the password of the user carried by the JWT, after checking the \
                   current one and that the new one is neither the current password nor one of the \
                   5 previous ones (MAIR-1418, asked to the authentication API, which keeps the \
                   history). Every other session of the user (other devices) is revoked in the \
                   same transaction and published to the Redis revocation list after the commit; \
                   the session of the request stays open.\n\n\
                   Each call spends the user's budget of current-password checks (5 per 15 \
                   minutes, right or wrong, shared with the e-mail change of \
                   `PATCH /api/v1/user/me/`, MAIR-746) before the hash is compared.",
    request_body(
        content = ChangePasswordView,
        description = "Current and new password.",
        example = json!({ "current_password": "Old-password-42", "new_password": "New-password-2026" })
    ),
    responses(
        (status = 204, description = "Password changed; the other sessions are revoked. Empty body."),
        (
            status = 400,
            description = "Malformed JSON body, unknown field, `new_password` shorter than 12 or longer than 255 characters, holding a control character or a commonly used password, or `current_password` longer than 255 characters. Nothing is changed.",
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
            description = "Wrong `current_password`, or the account has no password. Nothing is changed.",
            body = String,
            content_type = "text/plain",
            example = json!("The current password is incorrect.")
        ),
        (
            status = 409,
            description = "`new_password` is the current password or one of the 5 previous ones of the account (MAIR-1418). Nothing is changed: choose another password.",
            body = String,
            content_type = "text/plain",
            example = json!("password_reused: this password was used recently, choose a new one.")
        ),
        (
            status = 429,
            description = "The user already had their current password checked 5 times in the last 15 minutes, right or wrong (MAIR-746). Nothing is checked nor changed; the `Retry-After` header gives the seconds to wait.",
            body = String,
            content_type = "text/plain",
            headers(("Retry-After" = u64, description = "Seconds to wait before retrying")),
            example = json!("Too many requests, please try again later.")
        ),
        (
            status = 500,
            description = "Database error, or the authentication API did not answer the password checks; nothing is changed.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        )
    ),
    tag = "Users",
    security(
        ("jwt" = [])
    )
)]
#[post("/password")]
// actix-web runs each handler on a single-threaded runtime per worker: the future does not need
// to be Send even though it holds an HttpRequest across an .await.
#[allow(clippy::future_not_send)]
pub async fn change_my_password(
    user: AuthenticatedUser,
    view: ValidatedJson<ChangePasswordView>,
    request: HttpRequest,
    state: web::Data<AppState>,
    checker: web::Data<PasswordCheck>,
    limits: Option<web::Data<RateLimits>>,
) -> Result<impl Responder, ChangePasswordError> {
    // MAIR-746: every check spends the budget before the hash is compared.
    if let Some(limits) = limits {
        limits
            .password_check_per_user
            .hit(&user_key(user.id))
            .map_err(|refused| {
                tracing::warn!(
                    user_id = user.id,
                    retry_after = refused.retry_after_seconds,
                    "Current password checks rate limited on POST /user/me/password"
                );
                ChangePasswordError::TooManyRequests(refused.retry_after_seconds)
            })?;
    }
    let revoked = change_password(
        &state,
        &checker,
        user.id,
        current_session_id(&request),
        &view.into_inner(),
    )
    .await?;
    publish_revoked_sessions(state.get_redis(), &revoked).await;
    Ok(HttpResponse::NoContent().finish())
}
