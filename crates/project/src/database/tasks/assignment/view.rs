//! The assignee and title of a task, read around a change of its assignee to notify the new one
//! (MAIR-1396).

use mairie360_api_lib::database::db_interface::{id_to_sql, ApiRequestDto, QueryParam};
use serde::Deserialize;
use std::fmt::Display;

/// The assignee (`None` when the task has none) and the title of task `task_id` of `project_id`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TaskAssignment {
    pub title: String,
    pub assigned_to: Option<i32>,
}

#[derive(Debug, Deserialize)]
pub struct TaskAssignmentQueryView {
    task_id: u64,
    params: Vec<QueryParam>,
}

impl TaskAssignmentQueryView {
    #[must_use]
    pub fn new(project_id: u64, task_id: u64) -> Self {
        Self {
            task_id,
            params: vec![
                QueryParam::I32(id_to_sql(project_id)),
                QueryParam::I32(id_to_sql(task_id)),
            ],
        }
    }
}

impl ApiRequestDto for TaskAssignmentQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT jsonb_build_object('title', t.title, 'assigned_to', t.assigned_to) \
         FROM tasks t WHERE t.project_id = $1 AND t.id = $2"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for TaskAssignmentQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TaskAssignmentQueryView: task_id = {}", self.task_id)
    }
}
