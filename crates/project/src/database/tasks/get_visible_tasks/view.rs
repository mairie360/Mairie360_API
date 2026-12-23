use chrono::{DateTime, Utc};
use mairie360_api_lib::database::db_interface::{
    id_from_sql, id_to_sql, ApiRequestDto, QueryParam,
};
use serde::{Deserialize, Serialize};

use crate::database::tasks::get_project_tasks::view::Task;

/// Filters of the cross-project task list (MAIR-524). Every filter is optional; the values are the
/// database codes, already checked by the endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskFilters {
    /// Keeps the tasks assigned to this user.
    pub assigned_to: Option<u64>,
    /// Status groups kept: `todo`, `in_progress`, `completed`, `other` (any other stored value).
    /// Empty: every status of the active tasks.
    pub statuses: Vec<&'static str>,
    /// Keeps the tasks due at or before this instant (a task without due date never matches).
    pub due_before: Option<DateTime<Utc>>,
}

impl TaskFilters {
    /// Archived tasks are only listed when `completed` is asked for: a task is archived exactly
    /// when it is completed (MAIR-502), so every other list stays on the active tasks and their
    /// partial indexes.
    pub fn includes_archived(&self) -> bool {
        self.statuses.contains(&"completed")
    }
}

/// `SELECT` of the cross-project task list, its `WHERE` prefix (assignee, archived) given as a
/// literal so each variant is its own statement (no `$n IS NULL OR …` defeating the indexes).
///
/// The filtered tasks of the visible projects, `$scope` narrowing the scan of `tasks`.
macro_rules! matched_tasks_sql {
    ($scope:literal, $where:literal) => {
        concat!(
            "SELECT t.id, t.title, COALESCE(t.description, '') AS description, t.status, \
                    t.status_id, t.priority, t.created_at, t.assigned_to, t.due_date, t.start_date, t.archived_at, \
                    COALESCE(t.custom_fields, '{}'::jsonb) AS custom_fields, \
                    v.id AS project_id, v.title AS project_name \
             FROM tasks t JOIN visible v ON v.id = t.project_id \
             WHERE ",
            $scope,
            $where,
            " ($2 = '' OR (CASE WHEN t.status::text IN ('todo', 'in_progress', 'completed') \
                               THEN t.status::text ELSE 'other' END) = ANY (string_to_array($2, ','))) \
                  AND (NOT $4 OR t.due_date <= $3::timestamptz AT TIME ZONE 'UTC')"
        )
    };
}

/// `total` and the requested page of the `$matched` CTE, as one JSON document. The names (status,
/// assignee) are read for the rows of the page only.
macro_rules! tasks_page_sql {
    ($matched:literal) => {
        concat!(
            "SELECT jsonb_build_object( \
                'total', (SELECT count(*) FROM ",
            $matched,
            "), \
                'items', COALESCE((SELECT jsonb_agg(to_jsonb(r) - 'rn' ORDER BY r.rn) FROM ( \
                    SELECT pg.id, pg.title, pg.description, pg.status, pg.status_id, \
                           (SELECT name FROM project_task_statuses ps WHERE ps.id = pg.status_id) AS status_name, \
                           pg.priority, pg.created_at, \
                           pg.assigned_to, \
                           (SELECT NULLIF(concat_ws(' ', u.first_name, u.last_name), '') \
                            FROM users u WHERE u.id = pg.assigned_to) AS assigned_to_name, \
                           pg.due_date AT TIME ZONE 'UTC' AS due_date, \
                           pg.start_date AT TIME ZONE 'UTC' AS start_date, \
                           pg.archived_at AT TIME ZONE 'UTC' AS archived_at, pg.custom_fields, \
                           pg.project_id, pg.project_name, \
                           row_number() OVER (ORDER BY pg.due_date ASC NULLS LAST, pg.id) AS rn \
                    FROM (SELECT * FROM ",
            $matched,
            " m ORDER BY m.due_date ASC NULLS LAST, m.id \
                          LIMIT $5 OFFSET $6) pg) r), '[]'::jsonb))"
        )
    };
}

/// The visible projects are collected once (`project_visible_to_user_sql!`, user `$1`) in a
/// materialized CTE, then joined to the tasks. `total` and the page are planned separately
/// (`NOT MATERIALIZED`), so the page stops at `LIMIT`.
///
/// Two plans of the same rows, and `CASE` only runs one: up to 500 visible projects,
/// `few` reads the tasks of those projects alone (`idx_tasks_project_id`, or
/// `idx_tasks_assignee_due` with an assignee); beyond it (an administrator), `matched` walks the
/// tasks in due date order, cheaper when most of them are visible.
macro_rules! visible_tasks_sql {
    ($where:literal) => {
        concat!(
            "WITH visible AS MATERIALIZED ( \
                SELECT p.id, p.title FROM projects p WHERE ",
            crate::project_visible_to_user_sql!(),
            " ), few AS NOT MATERIALIZED ( ",
            matched_tasks_sql!(
                "t.project_id = ANY(ARRAY(SELECT id FROM visible)) AND ",
                $where
            ),
            " ), matched AS NOT MATERIALIZED ( ",
            matched_tasks_sql!("", $where),
            " ) SELECT CASE WHEN (SELECT count(*) FROM visible) <= 500 THEN (",
            tasks_page_sql!("few"),
            ") ELSE (",
            tasks_page_sql!("matched"),
            ") END"
        )
    };
}

/// One page of the tasks visible to a user across every project (MAIR-524), by due date (a task
/// without due date last), then id: the tasks of the projects visible to the user (see
/// `project_visible_to_user_sql!`), filtered by assignee, status and due date. Read with
/// `fetch_one::<PagedRows<VisibleTaskRow>, _>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetVisibleTasksQueryView {
    params: Vec<QueryParam>,
    assigned: bool,
    archived: bool,
}

impl GetVisibleTasksQueryView {
    pub fn new(user_id: u64, filters: &TaskFilters, limit: u32, offset: u32) -> Self {
        let mut params = vec![
            QueryParam::I32(id_to_sql(user_id)),
            QueryParam::Text(filters.statuses.join(",")),
            // A typed instant and a flag rather than a nullable text: once bound, `NOT $4 OR …`
            // folds away and the due date becomes an index condition.
            QueryParam::DateTime(filters.due_before.unwrap_or(DateTime::UNIX_EPOCH)),
            QueryParam::Bool(filters.due_before.is_some()),
            QueryParam::I64(i64::from(limit)),
            QueryParam::I64(i64::from(offset)),
        ];
        if let Some(assignee) = filters.assigned_to {
            params.push(QueryParam::I32(id_to_sql(assignee)));
        }
        Self {
            params,
            assigned: filters.assigned_to.is_some(),
            archived: filters.includes_archived(),
        }
    }

    pub fn user_id(&self) -> u64 {
        id_from_sql(self.params[0].as_i32())
    }
}

impl ApiRequestDto for GetVisibleTasksQueryView {
    fn query_sql(&self) -> &'static str {
        match (self.assigned, self.archived) {
            (true, false) => {
                visible_tasks_sql!("t.assigned_to = $7 AND t.archived_at IS NULL AND")
            }
            (true, true) => visible_tasks_sql!("t.assigned_to = $7 AND"),
            (false, false) => visible_tasks_sql!("t.archived_at IS NULL AND"),
            (false, true) => visible_tasks_sql!(""),
        }
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

/// A task of the cross-project list: the task, the name of its assignee and its project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VisibleTaskRow {
    #[serde(flatten)]
    pub task: Task,
    /// Display name of the assigned user (MAIR-1513), `None` when the task is assigned to nobody.
    #[serde(default)]
    pub assigned_to_name: Option<String>,
    pub project_id: i32,
    pub project_name: String,
}
