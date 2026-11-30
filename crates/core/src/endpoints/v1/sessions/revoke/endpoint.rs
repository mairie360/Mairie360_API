use crate::client_ip::client_ip;
use crate::database::sessions::revoke_session_by_token::RevokeSessionByTokenQueryView;
use crate::endpoints::db_error;
use crate::endpoints::v1::sessions::revoke::request_view::RevokeRequestView;
use crate::refresh_token;
use crate::session_revocation::publish_revoked_sessions;
use mairie360_api_lib::security::AuthenticatedUser;

use actix_web::http::StatusCode;
use actix_web::{post, web, HttpRequest, HttpResponse, Responder, ResponseError};

use crate::endpoints::validation::ValidatedJson;
use mairie360_api_lib::database::query_views::IsSessionTokenValidQueryView;
use mairie360_api_lib::state::AppState;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
enum RevokeError {
    InvalidToken,
    DatabaseError,
}

impl std::fmt::Display for RevokeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            Self::InvalidToken => {
                write!(f, "Session not found.")
            }
        }
    }
}

impl ResponseError for RevokeError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
            Self::InvalidToken => StatusCode::UNAUTHORIZED,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

async fn revoke_request(
    user: AuthenticatedUser,
    view: RevokeRequestView,
    state: web::Data<AppState>,
    ip_address: std::net::IpAddr,
) -> Result<(), RevokeError> {
    let user_id = user.id;
    // Sessions only store the digest of their refresh token (MAIR-390).
    let token_hash = refresh_token::hash(&view.refresh_token());

    let db_view = IsSessionTokenValidQueryView::new(user_id, token_hash.clone(), ip_address);

    let is_valid: Result<bool, _> = state.get_smart_db().fetch_scalar(&db_view).await;

    let db_view = match is_valid {
        Ok(true) => RevokeSessionByTokenQueryView::new(user_id, &token_hash),
        Ok(false) => return Err(RevokeError::InvalidToken),
        Err(e) => {
            db_error::log("revoke session: token check", &e);
            return Err(RevokeError::DatabaseError);
        }
    };

    // The revocation returns the ids it revoked, to publish to the other APIs (MAIR-264): no
    // separate read that could see another state (MAIR-420).
    let revoked: Vec<Uuid> = state
        .get_smart_db()
        .fetch_all(&db_view)
        .await
        .map_err(|e| {
            tracing::error!("Revoke session DB Error: {e}");
            RevokeError::DatabaseError
        })?;
    publish_revoked_sessions(state.get_redis(), &revoked).await;
    Ok(())
}

#[utoipa::path(
    post,
    path = "revoke",
    summary = "Revoke one of your sessions",
    description = "Revokes the session identified by its refresh token (for example another \
                   device). The token no longer works with `POST /api/v1/sessions/refresh`, the \
                   session moves to the history with `revoked_at` set, and the JWTs of that \
                   session are refused by Core right away. The session is also written to the \
                   Redis revocation list (`revoked:<session id>`, for `JWT_TIMEOUT`), so the other \
                   APIs refuse its JWTs once they run a `mairie360_api_lib` version that checks it.\n\n\
                   A user can only revoke their own sessions. To end the current session from \
                   its JWT alone, use `POST /api/v1/sessions/logout`.",
    request_body(
        content = RevokeRequestView,
        description = "Refresh token of the session to revoke.",
        example = json!({ "refresh_token": "example-refresh-token" })
    ),
    responses(
        (
            status = 200,
            description = "Session revoked.",
            body = String,
            content_type = "text/plain",
            example = json!("Session revoked successfully")
        ),
        (
            status = 400,
            description = "Malformed JSON body, missing `refresh_token`, or `refresh_token` longer than 512 characters or containing a control character.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `refresh_token`: must not contain control characters")
        ),
        (
            status = 401,
            description = "JWT of the request missing, invalid or expired, or refresh token unknown, already revoked, or not belonging to the signed-in user.",
            body = String,
            content_type = "text/plain",
            example = json!("Session not found.")
        ),
        (
            status = 500,
            description = "Database error during the revocation.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        )
    ),
    tag = "Sessions",
    security(
        ("jwt" = [])
    )
)]
#[post("/revoke")]
// actix-web runs every handler on a single-threaded runtime per worker: the future
// does not need to be Send even if it holds an HttpRequest (not Send) across an
// .await, unlike what this pedantic lint assumes.
#[allow(clippy::future_not_send)]
pub async fn revoke(
    user: AuthenticatedUser,
    body: ValidatedJson<RevokeRequestView>,
    request: HttpRequest,
    state: web::Data<AppState>,
) -> Result<impl Responder, RevokeError> {
    let view = body.into_inner();
    // Since mairie360_api_lib MAIR-125 the address no longer decides whether the token is valid:
    // it is only read for the signature of the view.
    let ip_address = client_ip(&request);

    revoke_request(user, view, state, ip_address)
        .await
        .map(|()| HttpResponse::Ok().body("Session revoked successfully"))
}
