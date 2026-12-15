use mairie360_api_lib::database::db_interface::{id_to_sql, ApiRequestDto, QueryParam};
use serde::{Deserialize, Serialize};
use std::fmt::Display;
use utoipa::ToSchema;

/// What a global search result is. Calendar finds events only.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[schema(as = CalendarSearchKind)]
#[serde(rename_all = "snake_case")]
pub enum GlobalSearchKind {
    /// An event; `id` is reusable in `GET /api/v1/events/{event_id}/`.
    Event,
}

/// One result of the global search.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[schema(as = CalendarSearchItem)]
pub struct GlobalSearchItem {
    pub kind: GlobalSearchKind,
    /// Id of the event.
    #[schema(example = 21)]
    pub id: i64,
    /// Name of the event.
    #[schema(example = "Town council")]
    pub title: String,
    /// First 120 characters of the description, `null` without one.
    #[schema(example = "Vote on the initial budget")]
    pub excerpt: Option<String>,
    /// Always `null` for an event (no parent item).
    #[schema(example = json!(null))]
    pub parent_id: Option<i64>,
    /// Start of the event (UTC, RFC 3339): events carry no modification date.
    #[schema(format = DateTime, example = "2026-12-05T18:00:00Z")]
    pub updated_at: String,
}

/// Events matching a global search (`GET /api/v1/calendar/search`), among those the caller sees in the
/// calendar: every public event, and the private ones they own or are a member of. An event
/// matches on its name through the trigram index. Names starting with the term come first, then
/// the latest start.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalSearchQueryView {
    params: Vec<QueryParam>,
}

impl GlobalSearchQueryView {
    /// `pattern` is the term already escaped for `LIKE` (see `like_escape`), `limit` bounded by
    /// the endpoint.
    pub fn new(user_id: u64, pattern: &str, limit: u64) -> Self {
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(user_id)),
                QueryParam::Text(pattern.to_string()),
                QueryParam::I64(i64::try_from(limit).unwrap_or(i64::MAX)),
            ],
        }
    }
}

impl ApiRequestDto for GlobalSearchQueryView {
    /// The answer is the `$3` events the caller sees whose name contains `$2`, the names starting with it first, then
    /// the newest first (`ORDER BY prefix DESC, start_date DESC, id DESC`).
    ///
    /// Sorting every match before the `LIMIT` reads the whole table when the term is frequent (the first letters of a
    /// search as you type, or the k6 term that matches the 50 000 seeded events): about 100 ms of CPU per search, which
    /// saturated Postgres in the staging k6 gate (MAIR-1391). So the newest 1 000 events are tried first, through
    /// `idx_events_dates`: when `$3` of them start with the term, they are the answer, since any other match is older
    /// and ranks no higher. Otherwise the full query runs, with the trigram index of `name`. Membership is a hashed
    /// `IN` in the window (one lookup of the caller's events), an `EXISTS` in the full query.
    fn query_sql(&self) -> &'static str {
        "WITH recent AS MATERIALIZED ( \
            SELECT w.id, w.name, w.description, w.start_date \
            FROM (SELECT e.id, e.name, e.description, e.start_date, e.visibility, e.owner_id \
                  FROM events e ORDER BY e.start_date DESC, e.id DESC LIMIT 1000) w \
            WHERE w.name ILIKE $2 || '%' \
              AND (w.visibility = 'public' OR w.owner_id = $1 \
                   OR w.id IN (SELECT em.event_id FROM event_members em WHERE em.user_id = $1)) \
            ORDER BY w.start_date DESC, w.id DESC \
            LIMIT $3), \
         enough AS (SELECT count(*) >= $3 AS yes FROM recent) \
         SELECT jsonb_build_object( \
            'kind', 'event', 'id', s.id, 'title', s.name, \
            'excerpt', NULLIF(left(btrim(COALESCE(s.description, '')), 120), ''), \
            'parent_id', NULL, \
            'updated_at', to_char(s.start_date AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')) \
         FROM ( \
            SELECT true AS prefix, r.start_date, r.id, r.name, r.description \
            FROM recent r WHERE (SELECT yes FROM enough) \
            UNION ALL \
            (SELECT e.name ILIKE $2 || '%', e.start_date, e.id, e.name, e.description \
             FROM events e \
             WHERE NOT (SELECT yes FROM enough) \
               AND e.name ILIKE '%' || $2 || '%' \
               AND (e.visibility = 'public' OR e.owner_id = $1 \
                    OR EXISTS (SELECT 1 FROM event_members em \
                               WHERE em.event_id = e.id AND em.user_id = $1)) \
             ORDER BY (e.name ILIKE $2 || '%') DESC, e.start_date DESC, e.id DESC \
             LIMIT $3) \
         ) s \
         ORDER BY s.prefix DESC, s.start_date DESC, s.id DESC \
         LIMIT $3"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for GlobalSearchQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The search term is not logged.
        write!(f, "GlobalSearchQueryView: limit={:?}", self.params[2])
    }
}
