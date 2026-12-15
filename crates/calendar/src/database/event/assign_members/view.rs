use std::fmt::Display;

use mairie360_api_lib::database::db_interface::{
    id_from_sql, id_to_sql, ApiRequestDto, QueryParam,
};

use crate::database::calendar::get::view::CALENDAR_CACHE_NAMESPACE;

/// Assigns every user of `$3` (an `int[]` literal) to the new event `$1` in one statement, when
/// all of them are in the assignment scope of the caller `$2` (Admin and Maire assign anyone, the
/// others themselves and the members of their groups; an unknown or archived account is never
/// assignable). Returns `true` once they are all inserted, `false` when one of them is refused, in
/// which case nothing is inserted. The caller assigning themselves is `accepted`, the others are
/// `pending`. The ids must be distinct (checked by the endpoint). A data-modifying CTE always runs
/// to completion, so the insert happens even though the final `SELECT` does not read it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AssignEventMembersQueryView {
    params: Vec<QueryParam>,
}

impl AssignEventMembersQueryView {
    pub fn new(event_id: u64, caller_id: u64, members: &[u64]) -> Self {
        let ids: Vec<String> = members
            .iter()
            .map(|&id| id_to_sql(id).to_string())
            .collect();
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(event_id)),
                QueryParam::I32(id_to_sql(caller_id)),
                QueryParam::Text(format!("{{{}}}", ids.join(","))),
            ],
        }
    }

    pub fn event_id(&self) -> u64 {
        id_from_sql(self.params[0].as_i32())
    }
}

impl ApiRequestDto for AssignEventMembersQueryView {
    fn query_sql(&self) -> &'static str {
        "WITH requested AS (SELECT DISTINCT unnest($3::text::int[]) AS id), \
         caller_assigns_anyone AS (SELECT EXISTS (SELECT 1 FROM user_roles ur \
            JOIN roles r ON r.id = ur.role_id \
            WHERE ur.user_id = $2 AND r.name IN ('Admin', 'Maire')) AS yes), \
         allowed AS (SELECT u.id FROM requested JOIN users u ON u.id = requested.id \
            WHERE COALESCE(u.is_archived, false) = false \
              AND (u.id = $2 \
                OR (SELECT yes FROM caller_assigns_anyone) \
                OR EXISTS (SELECT 1 FROM group_members caller_group \
                    JOIN group_members user_group ON user_group.group_id = caller_group.group_id \
                    WHERE caller_group.user_id = $2 AND user_group.user_id = u.id))), \
         all_allowed AS (SELECT (SELECT count(*) FROM allowed) = (SELECT count(*) FROM requested) AS yes), \
         inserted AS (INSERT INTO event_members (user_id, event_id, participation) \
            SELECT allowed.id, $1, CASE WHEN allowed.id = $2 THEN 'accepted' ELSE 'pending' END \
            FROM allowed WHERE (SELECT yes FROM all_allowed) RETURNING 1) \
         SELECT yes FROM all_allowed"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }

    /// The calendar pages show these rows: invalidated once the write is committed.
    fn invalidated_read_caches(&self) -> &'static [&'static str] {
        &[CALENDAR_CACHE_NAMESPACE]
    }
}

impl Display for AssignEventMembersQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "event_id: {}", self.event_id())
    }
}
