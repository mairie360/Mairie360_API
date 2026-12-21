use mairie360_api_lib::database::db_interface::{
    id_from_sql, id_to_sql, ApiRequestDto, QueryParam,
};

/// Stored status of a project (`project_status`). `Todo` and `Review` are the Kanban columns
/// before and after `Active` (MAIR-558).
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum ProjectStatus {
    Todo,
    Active,
    Review,
    Suspended,
    Archived,
    Completed,
    Error,
}

impl From<String> for ProjectStatus {
    fn from(s: String) -> Self {
        match s.as_str() {
            "todo" => ProjectStatus::Todo,
            "review" => ProjectStatus::Review,
            "suspended" => ProjectStatus::Suspended,
            "archived" => ProjectStatus::Archived,
            "completed" => ProjectStatus::Completed,
            "error" => ProjectStatus::Error,
            _ => ProjectStatus::Active,
        }
    }
}

impl std::fmt::Display for ProjectStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            ProjectStatus::Todo => "todo",
            ProjectStatus::Active => "active",
            ProjectStatus::Review => "review",
            ProjectStatus::Suspended => "suspended",
            ProjectStatus::Archived => "archived",
            ProjectStatus::Completed => "completed",
            ProjectStatus::Error => "error",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UpdateProjectStatusQueryView {
    params: Vec<QueryParam>,
}

impl UpdateProjectStatusQueryView {
    pub fn new(project_id: u64, status: ProjectStatus) -> Self {
        Self {
            params: vec![
                QueryParam::Text(status.to_string()),
                QueryParam::I32(id_to_sql(project_id)),
            ],
        }
    }

    pub fn status(&self) -> ProjectStatus {
        self.params[0].as_text().to_string().into()
    }

    pub fn project_id(&self) -> u64 {
        id_from_sql(self.params[1].as_i32())
    }
}

impl ApiRequestDto for UpdateProjectStatusQueryView {
    fn query_sql(&self) -> &'static str {
        "UPDATE projects SET status = $1::project_status WHERE id = $2"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }

    fn invalidated_read_caches(&self) -> &'static [&'static str] {
        crate::database::project::PROJECTS_READ_CACHES
    }
}

/// Records in `project_history` the closure or the reopening a status change causes, signed by the
/// agent who asks for it. Nothing is written when the change does not cross `completed` (a project
/// closed again, or one moved between two open statuses). Run it in the transaction of the update,
/// **before** it: it reads the status the project still has.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RecordProjectStatusChangeQueryView {
    params: Vec<QueryParam>,
}

impl RecordProjectStatusChangeQueryView {
    pub fn new(project_id: u64, changed_by: u64, new_status: ProjectStatus) -> Self {
        Self {
            params: vec![
                QueryParam::I32(id_to_sql(project_id)),
                QueryParam::I32(id_to_sql(changed_by)),
                QueryParam::Text(new_status.to_string()),
            ],
        }
    }
}

impl ApiRequestDto for RecordProjectStatusChangeQueryView {
    fn query_sql(&self) -> &'static str {
        "INSERT INTO project_history (project_id, action, changed_by, old_status, new_status, changed_at) \
         SELECT p.id, \
                CASE WHEN $3::project_status = 'completed' THEN 'closed' ELSE 'reopened' END, \
                $2, p.status, $3::project_status, clock_timestamp() \
         FROM projects p \
         WHERE p.id = $1 AND (p.status = 'completed') <> ($3::project_status = 'completed')"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}
