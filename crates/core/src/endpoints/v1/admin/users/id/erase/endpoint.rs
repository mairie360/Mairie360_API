//! Erasure of a user (GDPR art. 17, MAIR-289), distinct from the archiving of
//! `DELETE /api/v1/admin/users/{userId}/`. The compliance service of the instance runs it: the
//! Resend contact (it needs the e-mail), then `anonymize_user()` of the database, which follows the
//! `erasure` of every column of `gdpr/inventory.yaml`, then the S3 objects, the Redis keys and the
//! backup key. This API checks the request first (`fn_erasure_refusal`) and publishes to the
//! revocation list the sessions the database step closed.
use crate::compliance_client::{ComplianceErasure, ErasureError};
use crate::database::users::erasure::{ErasureRefusal, ErasureRefusalQueryView};
use crate::endpoints::admin_guard::AdminUser;
use crate::endpoints::db_error;
use crate::endpoints::v1::admin::users::id::erase::view::ErasureView;
use crate::session_revocation::publish_revoked_sessions;
use actix_web::{error::ResponseError, http::StatusCode, post, web, HttpResponse, Responder};
use mairie360_api_lib::state::AppState;

#[derive(Debug, Clone, PartialEq, Eq)]
enum EraseUserError {
    UnknownUser,
    Refused,
    DatabaseError,
    ComplianceUnavailable,
}

impl std::fmt::Display for EraseUserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownUser => write!(f, "Unknown user"),
            Self::Refused => write!(
                f,
                "This account cannot be erased: it is the seeded administrator, or no other active administrator can take over its groups, projects and events"
            ),
            Self::DatabaseError => write!(f, "Database error occurred"),
            Self::ComplianceUnavailable => write!(
                f,
                "The compliance service did not answer: send the request again, the steps already done are not repeated"
            ),
        }
    }
}

impl ResponseError for EraseUserError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::UnknownUser => StatusCode::NOT_FOUND,
            Self::Refused => StatusCode::CONFLICT,
            Self::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            Self::ComplianceUnavailable => StatusCode::BAD_GATEWAY,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

/// `fn_erasure_refusal()`: refuses here what `anonymize_user()` would refuse, before the
/// compliance service deletes anything outside the database (the Resend contact first).
async fn check_erasure(state: &AppState, user_id: u64) -> Result<(), EraseUserError> {
    let refusal: ErasureRefusal = state
        .get_smart_db()
        .fetch_one(&ErasureRefusalQueryView::new(user_id))
        .await
        .map_err(|error| {
            db_error::log("erase user: pre-check", &error);
            EraseUserError::DatabaseError
        })?;
    match refusal.reason.as_deref() {
        None => Ok(()),
        Some("unknown_user") => Err(EraseUserError::UnknownUser),
        Some(_) => Err(EraseUserError::Refused),
    }
}

/// The answer of the compliance service, and the closed sessions on the revocation list
/// (MAIR-264).
async fn erase_user(
    state: &AppState,
    compliance: &ComplianceErasure,
    user_id: u64,
) -> Result<(StatusCode, ErasureView), EraseUserError> {
    check_erasure(state, user_id).await?;
    let outcome = compliance
        .erase(user_id)
        .await
        .map_err(|error| match error {
            ErasureError::UnknownUser => EraseUserError::UnknownUser,
            ErasureError::Refused(_) => EraseUserError::Refused,
            ErasureError::Unavailable(reason) => {
                tracing::error!(user_id, reason = %reason, "erase user: compliance service");
                EraseUserError::ComplianceUnavailable
            }
        })?;
    let pending = outcome.pending_steps();
    let status = if outcome.anonymized() {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    let view = match &outcome.anonymization {
        Some(result) => {
            let published =
                publish_revoked_sessions(state.get_redis(), &result.revoked_sessions).await;
            ErasureView::new(result, published, pending)
        }
        None => ErasureView::without_anonymization(
            i32::try_from(user_id).map_err(|_| EraseUserError::UnknownUser)?,
            outcome.anonymized(),
            pending,
        ),
    };
    Ok((status, view))
}

#[utoipa::path(
    post,
    path = "erase",
    summary = "Erase a user (administration, GDPR)",
    description = "Right to erasure (GDPR art. 17, MAIR-289). Unlike `DELETE` (archiving), the \
                   account loses its identity for good. The compliance service of the instance \
                   runs the erasure everywhere, in order: the Resend contact, then \
                   `anonymize_user()` of the database (names, e-mail, phone, photo and biography \
                   cleared, password removed; memberships, sessions and preferences deleted; \
                   private events deleted; groups, projects and the other events handed over to \
                   an active administrator; shared content kept without its author's identity; \
                   the identity in the audit log replaced by a hash), then the S3 objects, the \
                   Redis keys and the backup key. The row stays, archived, so that references keep \
                   working, and cannot be restored. Administrators only. The account is checked \
                   first: nothing is erased anywhere when the erasure is refused (409).\n\n\
                   `200`: the account is anonymized (by this request, or already: \
                   `already_anonymized`); `pending_steps` lists the steps outside the database \
                   the service still retries. `202`: a step that must run before the database \
                   one failed (the Resend contact): the account is not anonymized yet, the service \
                   retries in the background; sending the request again is safe.\n\n\
                   The sessions closed are published to the revocation list, so their JWTs are \
                   refused by every API at once; `revocation_published` is `false` when Redis did \
                   not accept every one of them (Core refuses them anyway, the other APIs only \
                   until they expire).",
    params(("userId" = u64, Path, description = "User id.", example = 42)),
    responses(
        (status = 200, description = "Account anonymized (by this request, or already).", body = ErasureView, example = json!({"user_id": 42, "already_anonymized": false, "handed_over_to": 2, "deleted_private_events": 3, "revoked_sessions": 2, "revocation_published": true, "pending_steps": []})),
        (status = 202, description = "The erasure is started but the account is not anonymized yet: a step that must run first failed, the compliance service retries it.", body = ErasureView, example = json!({"user_id": 42, "already_anonymized": false, "handed_over_to": null, "deleted_private_events": null, "revoked_sessions": 0, "revocation_published": true, "pending_steps": ["resend", "database"]})),
        (status = 400, description = "`userId` in the path is not an integer.", body = String, content_type = "text/plain", example = json!("can not parse \"abc\" to a u64")),
        (status = 401, description = "`Authorization` header missing, invalid or expired JWT, or revoked session.", body = String, content_type = "text/plain", example = json!("Jeton expiré")),
        (status = 403, description = "The user is authenticated but is not an administrator.", body = String, content_type = "text/plain", example = json!("Forbidden: User is not an admin.")),
        (status = 404, description = "No account has this id.", body = String, content_type = "text/plain", example = json!("Unknown user")),
        (status = 409, description = "The account is the seeded administrator, or no other active administrator can take over its groups, projects and events. Nothing is changed.", body = String, content_type = "text/plain", example = json!("This account cannot be erased: it is the seeded administrator, or no other active administrator can take over its groups, projects and events")),
        (status = 500, description = "Database error during the check. Nothing is changed.", body = String, content_type = "text/plain", example = json!("Database error occurred")),
        (status = 502, description = "The compliance service did not answer. Some steps may be done: sending the request again resumes the erasure.", body = String, content_type = "text/plain", example = json!("The compliance service did not answer: send the request again, the steps already done are not repeated")),
    ),
    tag = "Admin - Users",
    security(("jwt" = []))
)]
#[post("/erase")]
pub async fn admin_erase_user(
    _: AdminUser,
    // Before the application data: an id that does not parse answers its documented `400`,
    // whatever the configuration of the module.
    path: web::Path<u64>,
    state: web::Data<AppState>,
    compliance: web::Data<ComplianceErasure>,
) -> Result<impl Responder, EraseUserError> {
    let (status, erased) = erase_user(&state, &compliance, path.into_inner()).await?;
    Ok(HttpResponse::build(status).json(erased))
}
