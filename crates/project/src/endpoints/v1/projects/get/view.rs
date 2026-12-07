use chrono::{DateTime, NaiveDate, Utc};
use mairie360_api_lib::database::db_interface::id_from_sql;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use crate::database::project::get_projects::view::{
    PriorityCounts, ProjectFilters, ProjectView, ProjectsPage, StatusCounts,
};
use crate::database::project::update_status::view::ProjectStatus as DbProjectStatus;
use crate::database::tasks::create_task::view::TaskPriority as DbTaskPriority;
use crate::endpoints::pagination::{Page, PageParams};
use crate::endpoints::v1::projects::project_id::get::view::TaskPriority;
use crate::endpoints::v1::projects::project_id::users::get::view::{ProjectMemberRole, User};
use crate::endpoints::validation::{
    check_list, check_opaque, check_optional, Validate, ValidationError, MAX_TITLE_LENGTH,
};

/// Values of `status`, and the status group each one keeps.
const STATUS_FILTERS: [(&str, &str); 6] = [
    ("Todo", "todo"),
    ("Active", "active"),
    ("Review", "review"),
    ("Suspended", "suspended"),
    ("Completed", "completed"),
    ("Error", "other"),
];
/// Values of `priority`, and the stored priority each one keeps. The database has no urgent
/// priority (an `Urgent` task is stored `High`), so no project is ever `Urgent`.
const PRIORITY_FILTERS: [(&str, &str); 3] =
    [("Low", "low"), ("Medium", "medium"), ("High", "high")];

fn names(table: &[(&'static str, &'static str)]) -> Vec<&'static str> {
    table.iter().map(|(name, _)| *name).collect()
}

fn codes(value: Option<&str>, table: &[(&str, &'static str)]) -> Vec<&'static str> {
    value.map_or_else(Vec::new, |value| {
        value
            .split(',')
            .filter_map(|item| {
                table
                    .iter()
                    .find(|(name, _)| *name == item)
                    .map(|(_, code)| *code)
            })
            .collect()
    })
}

/// Page and filters of `GET /api/v1/projects/` (MAIR-474). Every filter is optional and they combine
/// (AND); `summary` and `total` count the projects that match them all. Serialized as the key of
/// its read cache entry (MAIR-524), so every parameter, the page included, selects its own entry.
#[derive(Debug, Default, Clone, Deserialize, Serialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct GetProjectsQuery {
    /// Maximum number of projects returned, from 1 to 500. Defaults to 100. `0` is raised to 1 and a
    /// value above 500 is lowered to 500.
    #[param(minimum = 1, maximum = 500, default = 100, example = 20)]
    limit: Option<u32>,
    /// Number of matching projects skipped before the first one returned. Defaults to 0.
    #[param(minimum = 0, default = 0, example = 0)]
    offset: Option<u32>,
    /// Keeps the projects whose name or description contains this text, case-insensitive (at most
    /// 255 characters, no control character). `%`, `_` and `\` are plain characters, not wildcards.
    #[param(example = "market")]
    search: Option<String>,
    /// Keeps the projects with one of these statuses: a comma-separated list of `Todo`, `Active`,
    /// `Review`, `Suspended`, `Completed` and `Error` (a stored status the API does not interpret).
    #[param(example = "Active,Suspended")]
    status: Option<String>,
    /// Keeps the projects whose priority (chosen at creation or by a PATCH, `Medium` by default) is
    /// one of these: a comma-separated list of `Low`, `Medium` and `High` (an `Urgent` priority is
    /// stored `High`).
    #[param(example = "High,Medium")]
    priority: Option<String>,
    /// Keeps the projects whose date is at or before this instant (RFC 3339): their `deadline`
    /// (from midnight UTC), else the `due_date` of their tasks. A project without either never
    /// matches.
    #[param(value_type = Option<String>, format = DateTime, example = "2026-12-31T23:59:59Z")]
    due_before: Option<DateTime<Utc>>,
    /// Keeps the projects whose date (`deadline`, else `due_date`) is at or after this instant
    /// (RFC 3339). A project without either never matches.
    #[param(value_type = Option<String>, format = DateTime, example = "2026-01-01T00:00:00Z")]
    due_after: Option<DateTime<Utc>>,
}

impl GetProjectsQuery {
    pub fn page(&self) -> Page {
        PageParams::new(self.limit, self.offset).page()
    }

    /// The filters, as database codes (call after `validate`).
    pub fn filters(&self) -> ProjectFilters {
        ProjectFilters {
            search: self.search.clone().filter(|search| !search.is_empty()),
            statuses: codes(self.status.as_deref(), &STATUS_FILTERS),
            priorities: codes(self.priority.as_deref(), &PRIORITY_FILTERS),
            due_before: self.due_before,
            due_after: self.due_after,
        }
    }
}

impl Validate for GetProjectsQuery {
    fn validate(&self) -> Result<(), ValidationError> {
        check_optional(self.search.as_deref(), |search| {
            check_opaque("search", search, MAX_TITLE_LENGTH)
        })?;
        check_optional(self.status.as_deref(), |status| {
            check_list("status", status, &names(&STATUS_FILTERS))
        })?;
        check_optional(self.priority.as_deref(), |priority| {
            check_list("priority", priority, &names(&PRIORITY_FILTERS))
        })
    }
}

/// Status of a project, in the order of the Kanban columns. `Error` is never assignable: it only
/// flags, on read, a stored value the API does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, ToSchema)]
pub enum ProjectStatus {
    /// Not started yet ("To do" column).
    Todo,
    /// In progress. The status of a project created without one.
    Active,
    /// Work done, being reviewed.
    Review,
    /// On hold.
    Suspended,
    /// Closed, e.g. by `POST …/{project_id}/close/`.
    Completed,
    /// Unknown stored value. Refused in a request body (`400`).
    Error,
}

impl ProjectStatus {
    /// The stored status, `None` for `Error`, which cannot be written.
    pub fn stored(self) -> Option<DbProjectStatus> {
        match self {
            ProjectStatus::Error => None,
            status => Some(DbProjectStatus::from(status.to_string())),
        }
    }
}

/// The stored priority of a project or a task: the database has no urgent priority, so `Urgent` is
/// stored `High`. `None` for `Error`, which cannot be written.
pub fn stored_priority(priority: &TaskPriority) -> Option<DbTaskPriority> {
    match priority {
        TaskPriority::Error => None,
        TaskPriority::Urgent => Some(DbTaskPriority::High),
        priority => Some(DbTaskPriority::from(priority.to_string())),
    }
}

impl From<String> for ProjectStatus {
    fn from(value: String) -> Self {
        match value.as_str() {
            "todo" => ProjectStatus::Todo,
            "active" => ProjectStatus::Active,
            "review" => ProjectStatus::Review,
            "suspended" => ProjectStatus::Suspended,
            "completed" => ProjectStatus::Completed,
            _ => ProjectStatus::Error,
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
            ProjectStatus::Completed => "completed",
            ProjectStatus::Error => "error",
        };
        f.write_str(s)
    }
}

/// Project, as read by `GET /api/v1/projects/{project_id}/`.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct ProjetView {
    /// Id of the project, to reuse in `/api/v1/projects/{project_id}/`.
    #[schema(example = 12)]
    pub id: u64,
    /// Name of the project.
    #[schema(example = "Renovation of the market square")]
    pub name: String,
    /// Description of the project. Empty string if it has none — never `null`.
    #[schema(example = "2026 road works")]
    pub description: String,
    /// Current status. `Error` flags a stored value the API does not know; it cannot be assigned.
    pub status: ProjectStatus,
    /// Priority chosen at the creation of the project or by a PATCH; `Medium` when none was
    /// given. Never `Urgent`: an `Urgent` priority is stored `High` (MAIR-558).
    pub priority: TaskPriority,
    /// Group linked to the project, whose members all see it; `null` when none is linked.
    pub group: Option<ProjectGroupView>,
    /// Budget voted by the council for the project, in cents of euro (MAIR-1085: `1250000` is
    /// 12 500,00 €), or `null` when not filled in. Never negative.
    #[schema(minimum = 0, example = 1250000)]
    pub budget_voted: Option<i64>,
    /// Budget already committed (orders placed), in cents of euro (MAIR-1085), or `null` when not
    /// filled in. Never negative; it may exceed `budget_voted`.
    #[schema(minimum = 0, example = 480000)]
    pub budget_committed: Option<i64>,
    /// Role of the caller in this project (MAIR-1088): `manager` for its owner, the role of a
    /// member, `null` when the caller is not a member (an Admin, a Maire or a Responsable who
    /// sees it through a group or their role).
    pub my_role: Option<ProjectMemberRole>,
    /// Whether the caller may manage this project: update it, close or delete it, write its
    /// tasks, members, statuses and milestones (MAIR-1088: Admin, Maire, a Responsable who sees
    /// it, its owner, or a member with the `manager` role). A front hides the refused actions.
    #[schema(example = true)]
    pub can_manage: bool,
    /// Responsible of the project, chosen with `responsible_id` on its creation or a PATCH; `null`
    /// when none is recorded (projects created without one, or whose responsible left the members).
    pub responsible: Option<ProjectResponsibleView>,
    /// Deadline entered for the project (`YYYY-MM-DD`), set with `deadline` on its creation or a
    /// PATCH; `null` when none is recorded. Unlike `due_date` of the list, it does not depend on
    /// the tasks.
    #[schema(value_type = Option<String>, format = Date, example = "2027-06-30")]
    pub deadline: Option<NaiveDate>,
}

/// The responsible of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProjectResponsibleView {
    /// Core API id of the responsible, also listed among the members with the `manager` role
    /// while they stay a member.
    #[schema(example = 7)]
    pub id: u64,
    /// First and last name of the responsible, or `null` if it could not be resolved.
    #[schema(example = "Marie Durand")]
    pub name: Option<String>,
}

impl From<&crate::database::project::get_projects::view::ResponsibleRow>
    for ProjectResponsibleView
{
    fn from(row: &crate::database::project::get_projects::view::ResponsibleRow) -> Self {
        Self {
            id: id_from_sql(row.id),
            name: row.name.clone(),
        }
    }
}

/// A Core API group, as linked to a project or offered by `GET /api/v1/project-groups/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProjectGroupView {
    /// Id of the group, to send as `group_id` when creating or updating a project.
    #[schema(example = 3)]
    pub id: u64,
    /// Name of the group.
    #[schema(example = "Roads")]
    pub name: String,
}

impl From<&crate::database::project::group::view::GroupRow> for ProjectGroupView {
    fn from(row: &crate::database::project::group::view::GroupRow) -> Self {
        Self {
            id: id_from_sql(row.id),
            name: row.name.clone(),
        }
    }
}

impl From<ProjectView> for ProjetView {
    fn from(value: ProjectView) -> Self {
        Self {
            id: id_from_sql(value.id()),
            name: value.title().to_string(),
            description: value.description().unwrap_or_default().to_string(),
            status: value.status().to_string().into(),
            priority: value.priority().to_string().into(),
            group: value.group().map(Into::into),
            budget_voted: value.budget_voted(),
            budget_committed: value.budget_committed(),
            my_role: value.my_role().map(ProjectMemberRole::from_stored),
            can_manage: value.can_manage(),
            responsible: value.responsible().map(Into::into),
            deadline: value.deadline(),
        }
    }
}

/// Project of the list, with the aggregates of its tasks and its first members (MAIR-474).
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct ProjectListItemView {
    /// Id of the project, to reuse in `/api/v1/projects/{project_id}/`.
    #[schema(example = 12)]
    pub id: u64,
    /// Name of the project.
    #[schema(example = "Renovation of the market square")]
    pub name: String,
    /// Description of the project. Empty string if it has none — never `null`.
    #[schema(example = "2026 road works")]
    pub description: String,
    /// Current status. `Error` flags a stored value the API cannot interpret.
    pub status: ProjectStatus,
    /// Number of tasks of the project.
    #[schema(example = 12)]
    pub tasks_total: u64,
    /// Number of its tasks whose status is `Completed`.
    #[schema(example = 4)]
    pub tasks_completed: u64,
    /// Priority chosen at the creation of the project or by a PATCH; `Medium` when none was
    /// given. Never `Urgent`: an `Urgent` priority is stored `High` (MAIR-558).
    pub priority: TaskPriority,
    /// Earliest due date of its tasks, or `null` when none of them has one.
    #[schema(value_type = Option<String>, format = DateTime, example = "2026-10-15T00:00:00Z")]
    pub due_date: Option<DateTime<Utc>>,
    /// Its first 5 members, by last name, first name then id (`GET …/{project_id}/users/` lists them
    /// all).
    pub members: Vec<User>,
    /// Number of its members.
    #[schema(example = 7)]
    pub members_total: u64,
    /// Budget voted by the council for the project, in cents of euro (MAIR-1085: `1250000` is
    /// 12 500,00 €), or `null` when not filled in. Never negative.
    #[schema(minimum = 0, example = 1250000)]
    pub budget_voted: Option<i64>,
    /// Budget already committed (orders placed), in cents of euro (MAIR-1085), or `null` when not
    /// filled in. Never negative; it may exceed `budget_voted`.
    #[schema(minimum = 0, example = 480000)]
    pub budget_committed: Option<i64>,
    /// Role of the caller in this project (MAIR-1088): `manager` for its owner, the role of a
    /// member, `null` when the caller is not a member (an Admin, a Maire or a Responsable who
    /// sees it through a group or their role).
    pub my_role: Option<ProjectMemberRole>,
    /// Whether the caller may manage this project: update it, close or delete it, write its
    /// tasks, members, statuses and milestones (MAIR-1088: Admin, Maire, a Responsable who sees
    /// it, its owner, or a member with the `manager` role). A front hides the refused actions.
    #[schema(example = true)]
    pub can_manage: bool,
    /// Responsible of the project, chosen with `responsible_id` on its creation or a PATCH; `null`
    /// when none is recorded (projects created without one, or whose responsible left the members).
    pub responsible: Option<ProjectResponsibleView>,
    /// Deadline entered for the project (`YYYY-MM-DD`), set with `deadline` on its creation or a
    /// PATCH; `null` when none is recorded. Unlike `due_date` of the list, it does not depend on
    /// the tasks.
    #[schema(value_type = Option<String>, format = Date, example = "2027-06-30")]
    pub deadline: Option<NaiveDate>,
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

impl From<ProjectView> for ProjectListItemView {
    fn from(value: ProjectView) -> Self {
        Self {
            id: id_from_sql(value.id()),
            name: value.title().to_string(),
            description: value.description().unwrap_or_default().to_string(),
            status: value.status().to_string().into(),
            tasks_total: count(value.tasks_total()),
            tasks_completed: count(value.tasks_completed()),
            priority: value.priority().to_string().into(),
            due_date: value.due_date(),
            members: value.members().iter().cloned().map(User::from).collect(),
            members_total: count(value.members_total()),
            budget_voted: value.budget_voted(),
            budget_committed: value.budget_committed(),
            my_role: value.my_role().map(ProjectMemberRole::from_stored),
            can_manage: value.can_manage(),
            responsible: value.responsible().map(Into::into),
            deadline: value.deadline(),
        }
    }
}

/// Number of matching projects per status.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct ProjectStatusCountsView {
    #[schema(example = 2)]
    pub todo: u64,
    #[schema(example = 3)]
    pub active: u64,
    #[schema(example = 1)]
    pub review: u64,
    #[schema(example = 1)]
    pub suspended: u64,
    #[schema(example = 2)]
    pub completed: u64,
    /// Projects whose stored status the API does not interpret (listed with the `Error` status).
    #[schema(example = 0)]
    pub other: u64,
}

impl From<StatusCounts> for ProjectStatusCountsView {
    fn from(value: StatusCounts) -> Self {
        Self {
            todo: count(value.todo),
            active: count(value.active),
            review: count(value.review),
            suspended: count(value.suspended),
            completed: count(value.completed),
            other: count(value.other),
        }
    }
}

/// Number of matching projects per priority.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct ProjectPriorityCountsView {
    #[schema(example = 1)]
    pub low: u64,
    #[schema(example = 3)]
    pub medium: u64,
    #[schema(example = 2)]
    pub high: u64,
}

impl From<PriorityCounts> for ProjectPriorityCountsView {
    fn from(value: PriorityCounts) -> Self {
        Self {
            low: count(value.low),
            medium: count(value.medium),
            high: count(value.high),
        }
    }
}

/// Counts over every project matching the filters, whatever the page.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct ProjectsSummaryView {
    pub by_status: ProjectStatusCountsView,
    pub by_priority: ProjectPriorityCountsView,
}

/// Projects visible to the signed-in user.
#[derive(Debug, serde::Serialize, ToSchema)]
pub struct GetProjectsResultView {
    /// Projects of the page, newest first. Empty if no visible project matches the filters or the
    /// page is past the end.
    pub projects: Vec<ProjectListItemView>,
    /// Number of visible projects matching the filters, whatever the page.
    #[schema(example = 2)]
    pub total: u64,
    pub summary: ProjectsSummaryView,
}

impl From<ProjectsPage> for GetProjectsResultView {
    fn from(page: ProjectsPage) -> Self {
        Self {
            projects: page.items.into_iter().map(Into::into).collect(),
            total: count(page.total),
            summary: ProjectsSummaryView {
                by_status: page.by_status.into(),
                by_priority: page.by_priority.into(),
            },
        }
    }
}
