use actix_web::http::StatusCode;
use actix_web::{get, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;

use std::sync::Arc;

use documents::DocumentEngine;

use crate::certificate::{render, Attestation};
use crate::database::formations::get_my_certificates::view::{
    CompletedFormationRow, GetMyCertificatesQueryView,
};
use crate::endpoints::v1::formations::{pdf_attachment, PdfFile, YearQuery};
use crate::error::log_error;

#[derive(Debug, Clone, PartialEq)]
pub enum GetCertificatesError {
    InvalidYear,
    NoneCompleted,
    TooMany,
    DatabaseError,
    RenderError,
}

/// Attestations one yearly export holds at most: beyond it the route answers `413`, so one request
/// never renders an unbounded PDF.
pub const MAX_CERTIFICATES_PER_EXPORT: usize = 200;

impl std::fmt::Display for GetCertificatesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GetCertificatesError::InvalidYear => {
                write!(f, "Invalid `year`: must be between 2000 and 2100")
            }
            GetCertificatesError::NoneCompleted => {
                write!(f, "You completed no formation during this year.")
            }
            GetCertificatesError::TooMany => write!(
                f,
                "More than {MAX_CERTIFICATES_PER_EXPORT} formations completed this year: download \
                 their attestations one by one."
            ),
            GetCertificatesError::DatabaseError => {
                write!(f, "An error occurred while accessing the database.")
            }
            GetCertificatesError::RenderError => {
                write!(f, "The attestations could not be generated.")
            }
        }
    }
}

impl ResponseError for GetCertificatesError {
    fn status_code(&self) -> StatusCode {
        match self {
            GetCertificatesError::InvalidYear => StatusCode::BAD_REQUEST,
            GetCertificatesError::NoneCompleted => StatusCode::NOT_FOUND,
            GetCertificatesError::TooMany => StatusCode::PAYLOAD_TOO_LARGE,
            GetCertificatesError::DatabaseError | GetCertificatesError::RenderError => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

fn attestation(row: CompletedFormationRow) -> Attestation {
    Attestation {
        first_name: row.first_name().to_string(),
        last_name: row.last_name().to_string(),
        course_title: row.title().to_string(),
        category: row.category().map(str::to_string),
        completed_at: row.completed_at(),
        duration_seconds: row.duration_seconds(),
    }
}

async fn trigger_get_certificates(
    state: web::Data<AppState>,
    engine: Arc<DocumentEngine>,
    user_id: u64,
    year: i32,
) -> Result<Vec<u8>, GetCertificatesError> {
    // One row more than the cap tells an export over it from one exactly at it.
    let limit = u32::try_from(MAX_CERTIFICATES_PER_EXPORT + 1).unwrap_or(u32::MAX);
    let view = GetMyCertificatesQueryView::new(user_id, year, limit);
    let rows: Vec<CompletedFormationRow> =
        state
            .get_smart_db()
            .fetch_all(&view)
            .await
            .map_err(log_error(
                "trigger_get_certificates",
                GetCertificatesError::DatabaseError,
            ))?;
    if rows.is_empty() {
        return Err(GetCertificatesError::NoneCompleted);
    }
    if rows.len() > MAX_CERTIFICATES_PER_EXPORT {
        return Err(GetCertificatesError::TooMany);
    }
    let attestations: Vec<Attestation> = rows.into_iter().map(attestation).collect();
    // Layout and PDF writing are CPU work: they run on the blocking pool, never on an async
    // worker, which keeps serving the other requests meanwhile. The engine logs why a render
    // failed, without the data.
    web::block(move || render(&engine, &attestations))
        .await
        .map_err(log_error(
            "trigger_get_certificates",
            GetCertificatesError::RenderError,
        ))?
        .map_err(|_| GetCertificatesError::RenderError)
}

#[utoipa::path(
    get,
    params(YearQuery),
    path = "",
    summary = "Download the attestations of a year",
    description = "Returns one PDF holding one attestation page per formation the caller \
                   completed during a calendar year (the current one by default), by completion \
                   date. Each page is the one of \
                   `GET /api/v1/formations/{formation_id}/certificate/`. It is served as a \
                   download named `attestations-<year>.pdf`; `404` when the caller completed no \
                   formation that year, `413` when they completed more than 200 (download them \
                   one by one with the route above).",
    responses(
        (
            status = 200,
            description = "The attestations of the year, as a PDF download (`Content-Disposition: attachment`).",
            content_type = "application/pdf",
            body = inline(PdfFile),
            headers(
                ("Content-Disposition" = String, description = "`attachment; filename=\"attestations-<year>.pdf\"`")
            )
        ),
        (
            status = 400,
            description = "`year` is not an integer between 2000 and 2100.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `year`: must be between 2000 and 2100")
        ),
        (
            status = 401,
            description = "`Authorization` header missing, or JWT invalid or expired.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 404,
            description = "The caller completed no formation during the year.",
            body = String,
            content_type = "text/plain",
            example = json!("You completed no formation during this year.")
        ),
        (
            status = 413,
            description = "The caller completed more than 200 formations during the year: one export holds at most 200 attestations. Download them one by one with `GET /api/v1/formations/{formation_id}/certificate/`.",
            body = String,
            content_type = "text/plain",
            example = json!("More than 200 formations completed this year: download their attestations one by one.")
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
            description = "Database error, or the PDF could not be generated.",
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
#[get("/certificates/")]
pub async fn get_my_certificates(
    state: web::Data<AppState>,
    documents: Option<web::Data<DocumentEngine>>,
    auth_user: AuthenticatedUser,
    query: web::Query<YearQuery>,
) -> Result<impl Responder, GetCertificatesError> {
    let year = query.year().ok_or(GetCertificatesError::InvalidYear)?;
    let pdf = trigger_get_certificates(state, engine(documents), auth_user.id, year).await?;
    Ok(pdf_attachment(pdf, &format!("attestations-{year}.pdf")))
}

/// The engine of the server, or the templates of the binary when the module is mounted without it
/// (module tests).
fn engine(documents: Option<web::Data<DocumentEngine>>) -> Arc<DocumentEngine> {
    documents.map_or_else(DocumentEngine::shared_embedded, |data| data.into_inner())
}
