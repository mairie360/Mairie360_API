//! `GET /api/v1/search`: the global search of the shared header.
//!
//! Each module answers a search of its own, under its domain (`/user/search`, `/projects/search`,
//! `/calendar/search`, `/chats/search`, `/formations/search`), with the same item shape. This route
//! asks them all at once, each on the state of its module (its Postgres role), and merges what
//! they answer: the caller gets in one call what the front used to gather from five services. A
//! module that cannot search is named in `failed_modules` and the others still answer.

use actix_web::http::StatusCode;
use actix_web::{get, web, HttpResponse, Responder, ResponseError};
use mairie360_api_lib::security::AuthenticatedUser;
use mairie360_api_lib::state::AppState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, OpenApi, ToSchema};

use crate::modules::ModuleStates;

/// Shortest and longest searched term, in characters once trimmed (the rule of every module).
pub const MIN_TERM_LENGTH: usize = 2;
pub const MAX_TERM_LENGTH: usize = 100;
/// Results returned without `limit`, and the most a caller may ask for.
pub const DEFAULT_LIMIT: u64 = 8;
pub const MAX_LIMIT: u64 = 20;

/// Query of the global search. Both parameters are read as text so that a malformed value gets a
/// `400` naming it.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct GlobalSearchQuery {
    /// Searched text, case-insensitive and partial; leading and trailing spaces are ignored. From
    /// 2 to 100 characters once trimmed, no control character. `%` and `_` match themselves.
    #[param(required = true, value_type = String, min_length = 2, max_length = 100, example = "dupont")]
    q: Option<String>,
    /// Maximum number of results over every module, an integer from 1 to 20 (8 by default).
    #[param(value_type = Option<u64>, minimum = 1, maximum = 20, example = 8)]
    limit: Option<String>,
}

impl GlobalSearchQuery {
    /// The trimmed term and the limit, or the message of the `400`.
    ///
    /// # Errors
    ///
    /// The rule the query breaks, naming the parameter and never its value.
    pub fn validated(&self) -> Result<(&str, u64), String> {
        let Some(raw) = self.q.as_deref() else {
            return Err("Invalid `q`: is required".to_owned());
        };
        let term = raw.trim();
        let length = term.chars().count();
        if length < MIN_TERM_LENGTH {
            return Err(format!(
                "Invalid `q`: must be at least {MIN_TERM_LENGTH} characters"
            ));
        }
        if length > MAX_TERM_LENGTH {
            return Err(format!(
                "Invalid `q`: must be at most {MAX_TERM_LENGTH} characters"
            ));
        }
        if term.chars().any(char::is_control) {
            return Err("Invalid `q`: must not contain control characters".to_owned());
        }
        let limit = match self.limit.as_deref() {
            None => DEFAULT_LIMIT,
            Some(limit) => limit
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|limit| (1..=MAX_LIMIT).contains(limit))
                .ok_or_else(|| format!("Invalid `limit`: must be between 1 and {MAX_LIMIT}"))?,
        };
        Ok((term, limit))
    }
}

/// One result of the global search, whatever the module it comes from.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct GlobalSearchEntry {
    /// What the result is: `agent` (Core), `project` or `task` (Project), `event` (Calendar),
    /// `conversation` or `message` (Message), `course` (ELearning). It tells which route reads
    /// `id`.
    #[schema(example = "project")]
    kind: String,
    /// Id of the result, in the route of its kind.
    #[schema(example = 42)]
    id: i64,
    /// Name shown for the result: never empty.
    #[schema(example = "Jules Ferry school renovation")]
    title: String,
    /// Short text under the title, `null` when the kind has none.
    #[schema(example = "New windows and attic insulation")]
    excerpt: Option<String>,
    /// Id of the container of the result (the project of a task, the conversation of a message),
    /// `null` for the kinds that have none.
    #[schema(example = json!(null))]
    parent_id: Option<i64>,
    /// Last change of the result, RFC 3339 in UTC.
    #[schema(example = "2026-11-20T09:30:00Z")]
    updated_at: String,
}

/// Answer of the global search.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct GlobalSearchResult {
    /// At most `limit` results over every module: titles starting with `q` first, then the most
    /// recently changed. Empty when nothing matches.
    items: Vec<GlobalSearchEntry>,
    /// Modules that could not run their search (`core`, `project`, `calendar`, `message`,
    /// `elearning`): their results are missing from `items`. Empty when every module answered;
    /// when it is not, the list is partial and the client should say so.
    #[schema(example = json!([]))]
    failed_modules: Vec<String>,
}

/// Why the global search could not answer.
#[derive(Debug, PartialEq, Eq)]
pub enum GlobalSearchError {
    BadRequest(String),
    Unavailable,
}

impl std::fmt::Display for GlobalSearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadRequest(message) => f.write_str(message),
            Self::Unavailable => f.write_str("An error occurred while accessing the database."),
        }
    }
}

impl ResponseError for GlobalSearchError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unavailable => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code()).body(self.to_string())
    }
}

/// Modules asked by the global search.
const MODULE_COUNT: usize = 5;

/// The items of the modules that answered, and the names of those that could not search (`None`),
/// each logged: the caller gets a partial list that says what is missing.
#[must_use]
pub fn gathered(
    answers: [(&'static str, Option<Vec<Value>>); MODULE_COUNT],
) -> (Vec<Value>, Vec<&'static str>) {
    let mut items = Vec::new();
    let mut failed = Vec::new();
    for (module, found) in answers {
        match found {
            Some(found) => items.extend(found),
            None => {
                tracing::error!(module, "global search: the module could not search");
                failed.push(module);
            }
        }
    }
    (items, failed)
}

/// The best `limit` results of `items`: titles starting with `term` (whatever the case) first,
/// then the most recently changed. The order inside a module is the one it answered.
#[must_use]
pub fn merged(mut items: Vec<Value>, term: &str, limit: u64) -> Vec<Value> {
    let term = term.to_lowercase();
    let starts = |item: &Value| {
        item["title"]
            .as_str()
            .is_some_and(|title| title.to_lowercase().starts_with(&term))
    };
    // Stable: equal results keep the order their module gave them.
    items.sort_by(|a, b| {
        starts(b).cmp(&starts(a)).then_with(|| {
            b["updated_at"]
                .as_str()
                .unwrap_or_default()
                .cmp(a["updated_at"].as_str().unwrap_or_default())
        })
    });
    items.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    items
}

#[utoipa::path(
    get,
    path = "",
    operation_id = "search_everything",
    summary = "Search every module (global search)",
    description = "The global search of the shared header, in one call: the agents, projects and \
                   tasks, events, conversations and messages, and courses whose name (or, for some \
                   kinds, text) contains `q`, case-insensitive, among what the caller may see. \
                   Each module applies the access rules of its own search \
                   (`GET /api/v1/user/search`, `/projects/search`, `/calendar/search`, \
                   `/chats/search`, `/formations/search`), which stay available to search one \
                   domain only. Titles starting with `q` come first, then the most recently \
                   changed; `limit` bounds the whole answer, not each module.\n\n\
                   A module that cannot run its search does not fail the others: the answer is \
                   still `200`, without its results, and `failed_modules` names it so that the \
                   client can tell the list is partial. Only when every module fails is the \
                   answer `500`.\n\n\
                   Not cached: the result depends on the term.",
    params(GlobalSearchQuery),
    responses(
        (
            status = 200,
            description = "At most `limit` results over every module that answered, best match first; `failed_modules` lists the modules whose results are missing (empty when all answered). `items` is empty when nothing matches.",
            body = GlobalSearchResult,
            example = json!({
                "items": [
                    {
                        "kind": "project",
                        "id": 42,
                        "title": "Jules Ferry school renovation",
                        "excerpt": "New windows and attic insulation",
                        "parent_id": null,
                        "updated_at": "2026-11-20T09:30:00Z"
                    },
                    {
                        "kind": "agent",
                        "id": 51,
                        "title": "Jules Martin",
                        "excerpt": null,
                        "parent_id": null,
                        "updated_at": "2026-11-18T14:05:00Z"
                    }
                ],
                "failed_modules": []
            })
        ),
        (
            status = 400,
            description = "`q` is missing, shorter than 2 or longer than 100 characters once trimmed, or holds a control character; or `limit` is not an integer from 1 to 20.",
            body = String,
            content_type = "text/plain",
            example = json!("Invalid `q`: must be at least 2 characters")
        ),
        (
            status = 401,
            description = "Missing `Authorization` header, invalid or expired JWT, or revoked session.",
            body = String,
            content_type = "text/plain",
            example = json!("Unauthorized: No JWT token provided.")
        ),
        (
            status = 500,
            description = "No module could run its search.",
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
    modules: Option<web::Data<ModuleStates>>,
    query: web::Query<GlobalSearchQuery>,
) -> Result<impl Responder, GlobalSearchError> {
    let (term, limit) = query.validated().map_err(GlobalSearchError::BadRequest)?;
    let Some(modules) = modules else {
        tracing::error!("global search without the module states in app data");
        return Err(GlobalSearchError::Unavailable);
    };
    // Each module searches on its own state; Core runs on the state of the server.
    let (core, project, calendar, message, elearning) = tokio::join!(
        core_api::endpoints::v1::search::endpoint::search_items(
            state.clone(),
            caller.id,
            term,
            limit
        ),
        project_api::endpoints::v1::search::endpoint::search_items(
            modules.project.clone(),
            caller.id,
            term,
            limit
        ),
        calendar_api::endpoints::v1::search::endpoint::search_items(
            modules.calendar.clone(),
            caller.id,
            term,
            limit
        ),
        message_api::endpoints::v1::search::endpoint::search_items(
            modules.message.state.clone(),
            caller.id,
            term,
            limit
        ),
        elearning_api::endpoints::v1::search::endpoint::search_items(
            modules.elearning.state.clone(),
            caller.id,
            term,
            limit
        ),
    );
    let (items, failed_modules) = gathered([
        ("core", core),
        ("project", project),
        ("calendar", calendar),
        ("message", message),
        ("elearning", elearning),
    ]);
    // Nothing to answer with when every module failed: that is an error, not an empty result.
    if failed_modules.len() == MODULE_COUNT {
        return Err(GlobalSearchError::Unavailable);
    }
    Ok(HttpResponse::Ok().json(serde_json::json!({
        "items": merged(items, term, limit),
        "failed_modules": failed_modules,
    })))
}

#[derive(OpenApi)]
#[openapi(
    paths(global_search),
    components(schemas(GlobalSearchResult, GlobalSearchEntry)),
    tags((name = "Search", description = "The global search of the shared header, over every module at once, and the search of each module under its domain."))
)]
pub struct GlobalSearchDoc;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn query(q: Option<&str>, limit: Option<&str>) -> GlobalSearchQuery {
        GlobalSearchQuery {
            q: q.map(str::to_owned),
            limit: limit.map(str::to_owned),
        }
    }

    #[test]
    fn the_term_is_trimmed_and_the_limit_defaults_to_eight() {
        assert_eq!(query(Some("  école "), None).validated(), Ok(("école", 8)));
        assert_eq!(query(Some("ab"), Some(" 20 ")).validated(), Ok(("ab", 20)));
    }

    #[test]
    fn a_refused_query_names_the_parameter_and_not_its_value() {
        for (q, limit, parameter) in [
            (None, None, "`q`"),
            (Some("a"), None, "`q`"),
            (Some("  a  "), None, "`q`"),
            (Some("a\u{0}b"), None, "`q`"),
            (Some("ecole"), Some("0"), "`limit`"),
            (Some("ecole"), Some("21"), "`limit`"),
            (Some("ecole"), Some("many"), "`limit`"),
        ] {
            let message = query(q, limit).validated().unwrap_err();
            assert!(message.contains(parameter), "{message}");
            assert!(!message.contains("many") && !message.contains("ecole"));
        }
        let long = "a".repeat(MAX_TERM_LENGTH + 1);
        assert!(query(Some(&long), None).validated().is_err());
    }

    fn item(kind: &str, title: &str, updated_at: &str) -> Value {
        json!({ "kind": kind, "id": 1, "title": title, "excerpt": null, "parent_id": null, "updated_at": updated_at })
    }

    #[test]
    fn titles_starting_with_the_term_come_first_then_the_most_recent() {
        let items = vec![
            item("task", "Budget de l'école", "2026-11-20T09:00:00Z"),
            item("project", "École Jules Ferry", "2026-11-01T09:00:00Z"),
            item("event", "ÉCOLE: conseil", "2026-11-10T09:00:00Z"),
            item("agent", "Jean Ecole", "2026-11-25T09:00:00Z"),
        ];
        let order: Vec<String> = merged(items, "école", 10)
            .iter()
            .map(|item| item["kind"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(order, ["event", "project", "agent", "task"]);
    }

    #[test]
    fn a_failing_module_is_named_and_the_others_still_answer() {
        let found = |kind: &str| Some(vec![item(kind, "Voirie", "2026-11-20T09:00:00Z")]);
        let (items, failed) = gathered([
            ("core", found("agent")),
            ("project", None),
            ("calendar", found("event")),
            ("message", None),
            ("elearning", Some(Vec::new())),
        ]);
        assert_eq!(items.len(), 2);
        assert_eq!(failed, ["project", "message"]);

        let (items, failed) = gathered([
            ("core", None),
            ("project", None),
            ("calendar", None),
            ("message", None),
            ("elearning", None),
        ]);
        assert!(items.is_empty());
        assert_eq!(failed.len(), MODULE_COUNT);
    }

    #[test]
    fn the_limit_bounds_the_whole_answer() {
        let items = (0..30)
            .map(|day| {
                item(
                    "project",
                    "Voirie",
                    &format!("2026-11-{:02}T09:00:00Z", day + 1),
                )
            })
            .collect();
        let kept = merged(items, "voirie", 8);
        assert_eq!(kept.len(), 8);
        assert_eq!(kept[0]["updated_at"], "2026-11-30T09:00:00Z");
    }
}
