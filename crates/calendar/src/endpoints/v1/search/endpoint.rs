use crate::database::search::view::{GlobalSearchItem, GlobalSearchQueryView};
use crate::endpoints::error::{database_error, ApiError};
use crate::endpoints::v1::search::view::{like_escape, GlobalSearchResultView, SearchQuery};
use actix_web::{get, web, HttpResponse, Responder};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;

/// This module's part of the global search of the single API (`GET /api/v1/search`): what its own
/// search route answers for `term`, as JSON items. `None` when the search failed (the cause is
/// already logged).
pub async fn search_items(
    state: web::Data<AppState>,
    caller_id: u64,
    term: &str,
    limit: u64,
) -> Option<Vec<serde_json::Value>> {
    let view = GlobalSearchQueryView::new(caller_id, &like_escape(term), limit);
    let items: Vec<GlobalSearchItem> = state
        .get_smart_db()
        .fetch_all(&view)
        .await
        .map_err(|error| tracing::error!("global_search: {error:?}"))
        .ok()?;
    serde_json::to_value(items).ok()?.as_array().cloned()
}

#[utoipa::path(
    get,
    path = "",
    operation_id = "search_calendar",
    summary = "Search the events (global search)",
    description = "Calendar's part of the global search of the shared header: every module \
                   answers a search of its own with the same shape, and `GET /api/v1/search` \
                   merges them. This one returns the **events** (`kind = event`) whose name contains `q`, \
                   case-insensitive, among those the caller sees in the calendar: every public \
                   event, and the private ones they own or are a member of. Names starting with \
                   `q` come first, then the latest start; `updated_at` is the start of the event \
                   (events carry no modification date).\n\n\
                   Not cached: the result depends on the term.",
    params(SearchQuery),
    responses(
        (
            status = 200,
            description = "At most `limit` events, best match first. Empty when nothing matches.",
            body = GlobalSearchResultView,
            example = json!({
                "items": [
                    {
                        "kind": "event",
                        "id": 21,
                        "title": "Town council",
                        "excerpt": "Vote on the initial budget",
                        "parent_id": null,
                        "updated_at": "2026-12-05T18:00:00Z"
                    }
                ]
            })
        ),
        (
            status = 400,
            description = "`q` is missing, shorter than 2 or longer than 100 characters once trimmed, or holds a control character; or `limit` is outside 1–20.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `q`: must be at least 2 characters.")
        ),
        (
            status = 401,
            description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
            body = String,
            content_type = "text/plain",
            example = json!("Jeton expiré")
        ),
        (
            status = 429,
            description = "The caller exceeded their request quota (`RATE_LIMIT_PER_SECOND` per second on \
                           average, bursts of `RATE_LIMIT_BURST`, counted per user). The \
                           `Retry-After` header gives the seconds to wait.",
            body = String,
            content_type = "text/plain",
            example = json!("Too many requests, retry in 1s.")
        ),
        (
            status = 500,
            description = "Database error while searching.",
            body = String,
            content_type = "text/plain",
            example = json!("An error occurred while accessing the database.")
        )
    ),
    tag = "Search",
    security(
        ("jwt" = [])
    )
)]
#[get("")]
pub async fn global_search(
    caller: AuthenticatedUser,
    state: web::Data<AppState>,
    query: web::Query<SearchQuery>,
) -> Result<impl Responder, ApiError> {
    query.validate()?;
    let view = GlobalSearchQueryView::new(caller.id, &like_escape(query.term()), query.limit());
    let items: Vec<GlobalSearchItem> = state
        .get_smart_db()
        .fetch_all(&view)
        .await
        .map_err(database_error)?;
    Ok(HttpResponse::Ok().json(GlobalSearchResultView { items }))
}
