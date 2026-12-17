use actix_web::http::StatusCode;
use actix_web::{get, post, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;

use crate::database::formations::is_enrolled::view::IsEnrolledQueryView;
use crate::database::formations::list_reviews::view::ListReviewsQueryView;
use crate::database::formations::publish_review::view::{
    PublishReviewQueryView, PublishReviewRow, ReviewRow,
};
use crate::endpoints::v1::formations::formation_id::reviews::view::{
    PublishReviewView, ReviewListView, ReviewView,
};
use crate::endpoints::v1::formations::formation_id::FormationIdParams;
use crate::endpoints::validation::ValidatedJson;
use crate::error::log_error;

#[derive(Debug, Clone, PartialEq)]
pub enum ReviewError {
    Forbidden,
    NotCompleted,
    DatabaseError,
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReviewError::Forbidden => write!(f, "You are not enrolled in this formation."),
            ReviewError::NotCompleted => write!(f, "Complete the formation before reviewing it."),
            ReviewError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
        }
    }
}

impl ResponseError for ReviewError {
    fn status_code(&self) -> StatusCode {
        match self {
            ReviewError::Forbidden => StatusCode::FORBIDDEN,
            ReviewError::NotCompleted => StatusCode::CONFLICT,
            ReviewError::DatabaseError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

fn to_view(row: &ReviewRow) -> ReviewView {
    ReviewView {
        id: u64::try_from(row.user_id()).unwrap_or_default(),
        author: row.author().to_string(),
        rating: u8::try_from(row.rating()).unwrap_or_default(),
        comment: row.comment().to_string(),
        updated_at: row.updated_at().to_string(),
    }
}

#[utoipa::path(
    get,
    params(FormationIdParams),
    path = "",
    operation_id = "list_formation_reviews",
    summary = "Read the written reviews of one of your formations",
    description = "The written reviews of a formation (the ratings given without a comment are \
                   not listed), most recent first, at most 100. Only a caller enrolled in the \
                   formation (`403` otherwise, admins included, and for an unknown formation) \
                   reads them.",
    responses(
        (
            status = 200,
            description = "The reviews.",
            body = ReviewListView,
            example = json!({ "reviews": [{
                "id": 2, "author": "Claire Martin", "rating": 4,
                "comment": "Formation claire et utile.", "updated_at": "2026-12-11T10:00:00Z"
            }] })
        ),
        (
            status = 400,
            description = "A path segment is not an integer.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid path: ids are integers.")
        ),
        (
            status = 401,
            description = "`Authorization` header missing, or JWT invalid or expired.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 403,
            description = "The caller is not enrolled in this formation, or the formation does not exist.",
            body = String,
            content_type = "text/plain",
            example = json!("You are not enrolled in this formation.")
        ),
        (
            status = 429,
            description = "The caller exceeded their request quota (per user, `RATE_LIMIT_PER_SECOND` / `RATE_LIMIT_BURST`). `Retry-After` gives the seconds to wait.",
            body = String,
            content_type = "text/plain",
            example = json!("Too many requests, retry in 1 s.")
        ),
        (
            status = 500,
            description = "Database error.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Formations",
)]
#[get("/reviews/")]
pub async fn list_formation_reviews(
    state: web::Data<AppState>,
    auth_user: AuthenticatedUser,
    params: web::Path<FormationIdParams>,
) -> Result<impl Responder, ReviewError> {
    let db = state.get_smart_db();
    let enrolled: bool = db
        .fetch_scalar(&IsEnrolledQueryView::new(
            auth_user.id,
            params.formation_id(),
        ))
        .await
        .map_err(log_error(
            "list_formation_reviews",
            ReviewError::DatabaseError,
        ))?;
    if !enrolled {
        return Err(ReviewError::Forbidden);
    }
    let rows: Vec<ReviewRow> = db
        .fetch_all(&ListReviewsQueryView::new(params.formation_id()))
        .await
        .map_err(log_error(
            "list_formation_reviews",
            ReviewError::DatabaseError,
        ))?;
    Ok(HttpResponse::Ok().json(ReviewListView {
        reviews: rows.iter().map(to_view).collect(),
    }))
}

#[utoipa::path(
    post,
    params(FormationIdParams),
    path = "",
    operation_id = "publish_formation_review",
    summary = "Publish your written review of a formation",
    description = "Records the rating (1 to 5) and the written review the caller gives a \
                   formation, or replaces the ones they gave before. Only a caller enrolled in \
                   the formation (`403` otherwise, admins included, and for an unknown formation) \
                   who completed it (`409` otherwise) may review it. The rating counts in the \
                   formation's average like the one of `POST /api/v1/formations/{formation_id}/rating/`.",
    request_body(
        content = PublishReviewView,
        description = "The rating, from 1 to 5, and the review.",
        example = json!({ "rating": 4, "comment": "Formation claire et utile." })
    ),
    responses(
        (
            status = 200,
            description = "Review recorded.",
            body = ReviewView,
            example = json!({
                "id": 2, "author": "Claire Martin", "rating": 4,
                "comment": "Formation claire et utile.", "updated_at": "2026-12-11T10:00:00Z"
            })
        ),
        (
            status = 400,
            description = "Malformed body, `rating` outside 1 to 5, empty or too long `comment`, or a path segment that is not an integer.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `comment`: must not be empty")
        ),
        (
            status = 401,
            description = "`Authorization` header missing, or JWT invalid or expired.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 403,
            description = "The caller is not enrolled in this formation, or the formation does not exist.",
            body = String,
            content_type = "text/plain",
            example = json!("You are not enrolled in this formation.")
        ),
        (
            status = 409,
            description = "The caller has not completed the formation yet. Nothing is recorded.",
            body = String,
            content_type = "text/plain",
            example = json!("Complete the formation before reviewing it.")
        ),
        (
            status = 429,
            description = "The caller exceeded their request quota (per user, `RATE_LIMIT_PER_SECOND` / `RATE_LIMIT_BURST`). `Retry-After` gives the seconds to wait.",
            body = String,
            content_type = "text/plain",
            example = json!("Too many requests, retry in 1 s.")
        ),
        (
            status = 500,
            description = "Database error.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        ),
    ),
    security(
        ("jwt" = [])
    ),
    tag = "Formations",
)]
#[post("/reviews/")]
pub async fn publish_formation_review(
    state: web::Data<AppState>,
    auth_user: AuthenticatedUser,
    params: web::Path<FormationIdParams>,
    body: ValidatedJson<PublishReviewView>,
) -> Result<impl Responder, ReviewError> {
    let body = body.into_inner();
    // Checks and upsert in one statement (MAIR-420).
    let view = PublishReviewQueryView::new(
        auth_user.id,
        params.formation_id(),
        body.rating(),
        body.comment(),
    );
    let outcome: PublishReviewRow =
        state
            .get_smart_db()
            .fetch_one(&view)
            .await
            .map_err(log_error(
                "publish_formation_review",
                ReviewError::DatabaseError,
            ))?;
    if !outcome.enrolled() {
        return Err(ReviewError::Forbidden);
    }
    if !outcome.completed() {
        return Err(ReviewError::NotCompleted);
    }
    let review = outcome.into_review().ok_or(ReviewError::DatabaseError)?;
    Ok(HttpResponse::Ok().json(to_view(&review)))
}
