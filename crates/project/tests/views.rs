//! Tests unitaires des vues de requête (`src/database/**/view.rs`).
//!
//! Contrairement à `tests/queries/`, ces tests ne touchent ni Postgres ni Docker :
//! ils vérifient la construction des `QueryView` (accesseurs, ordre des
//! paramètres, SQL) et les conversions d'enums (`From<String>` / `Display`) ainsi
//! que la (dé)sérialisation des DTOs de résultat.

use mairie360_api_lib::database::db_interface::ApiRequestDto;

use project_api::database::project::create::view::CreateProjectQueryView;
use project_api::database::project::delete::view::DeleteProjectQueryView;
use project_api::database::project::get_projects::view::{GetProjectsQueryView, ProjectView};
use project_api::database::project::update_status::view::{
    ProjectStatus, RecordProjectStatusChangeQueryView, UpdateProjectStatusQueryView,
};
use project_api::database::tasks::collaboration::view::{TaskHistoryEntry, TaskHistoryRow};
use project_api::database::tasks::create_task::view::{
    CreateTaskQueryView, TaskPriority, TaskStatus,
};
use project_api::database::tasks::delete_task::view::DeleteTaskQueryView;
use project_api::database::tasks::get_project_tasks::view::{
    DynamicTaskField, FieldType, GetProjectTasksQueryView, Task,
};
use project_api::database::tasks::patch_task::view::{PatchTaskQueryView, TaskChanges};
use project_api::database::users::add_user_to_project::view::AddUserToProjectQueryView;
use project_api::database::users::get_project_users::view::GetProjectUsersQueryView;
use project_api::database::users::remove_user_from_project::view::RemoveUserFromProjectQueryView;

// ---------------------------------------------------------------------------
// project
// ---------------------------------------------------------------------------

#[test]
fn create_project_view_accessors() {
    let view = CreateProjectQueryView::new("Titre", Some("Desc"), 42);
    assert_eq!(view.title(), "Titre");
    assert_eq!(view.description(), "Desc");
    assert_eq!(view.owner_id(), 42);
    // Status and priority (MAIR-558), empty for the table defaults; no template (MAIR-566), the
    // default one; no responsible (MAIR-1196).
    assert_eq!(view.query_params().len(), 9);
    assert_eq!(view.query_params()[7].as_option_i32(), None);
    // No deadline (MAIR-1199): empty, stored NULL.
    assert_eq!(view.query_params()[8].as_text(), "");
    assert_eq!(view.query_params()[3].as_text(), "");
    assert_eq!(view.query_params()[4].as_text(), "");
    assert_eq!(view.query_params()[5].as_option_i32(), None);
    let view = view.with_template(Some(4));
    assert_eq!(view.query_params()[5].as_option_i32(), Some(4));
    assert!(view.query_sql().contains("INSERT INTO projects"));
    // The linked group goes with the creation, in the same statement.
    assert_eq!(view.query_params()[6].as_option_i32(), None);
    let view = view.with_group(Some(3));
    assert_eq!(view.query_params()[6].as_option_i32(), Some(3));
    assert!(view.query_sql().contains("INSERT INTO project_groups"));
    // The responsible is recorded and made a manager member in the same statement (MAIR-1196).
    let view = view.with_responsible(Some(9));
    assert_eq!(view.query_params()[7].as_option_i32(), Some(9));
    assert!(view.query_sql().contains("'manager'"));
    let view = view.with_deadline(chrono::NaiveDate::from_ymd_opt(2027, 6, 30));
    assert_eq!(view.query_params()[8].as_text(), "2027-06-30");

    let view = view
        .with_status(ProjectStatus::Todo)
        .with_priority(TaskPriority::High);
    assert_eq!(view.query_params()[3].as_text(), "todo");
    assert_eq!(view.query_params()[4].as_text(), "high");
}

#[test]
fn create_project_view_none_description_is_empty() {
    let view = CreateProjectQueryView::new("Titre", None, 1);
    assert_eq!(view.description(), "");
}

#[test]
fn delete_project_view_accessors() {
    let view = DeleteProjectQueryView::new(7);
    assert_eq!(view.project_id(), 7);
    assert_eq!(view.query_params().len(), 1);
    assert!(view.query_sql().contains("DELETE FROM projects"));
}

#[test]
fn get_projects_view_accessors() {
    let view = GetProjectsQueryView::new(9, 50, 100);
    assert_eq!(view.user_id(), 9);
    assert_eq!(view.query_params().len(), 8);
    assert_eq!(view.query_params()[6].as_i64(), 50);
    assert_eq!(view.query_params()[7].as_i64(), 100);
    assert!(view.query_sql().contains("project_members"));
    assert!(view
        .query_sql()
        .contains("'total', (SELECT count(*) FROM filtered)"));
}

#[test]
fn project_view_deserializes_and_exposes_fields() {
    let with_desc: ProjectView =
        serde_json::from_str(r#"{"id":3,"title":"P","description":"D","status":"active"}"#)
            .unwrap();
    assert_eq!(with_desc.id(), 3);
    assert_eq!(with_desc.title(), "P");
    assert_eq!(with_desc.description(), Some("D"));
    assert_eq!(with_desc.status(), "active");

    let no_desc: ProjectView =
        serde_json::from_str(r#"{"id":4,"title":"Q","description":null,"status":"completed"}"#)
            .unwrap();
    assert_eq!(no_desc.description(), None);
}

#[test]
fn update_status_view_accessors() {
    let view = UpdateProjectStatusQueryView::new(5, ProjectStatus::Suspended);
    assert_eq!(view.project_id(), 5);
    assert_eq!(view.status(), ProjectStatus::Suspended);
    assert_eq!(view.query_params().len(), 2);
    assert!(view.query_sql().contains("UPDATE projects SET status"));
}

#[test]
fn mair_1501_record_status_change_view_signs_the_change_and_only_crosses_completed() {
    let view = RecordProjectStatusChangeQueryView::new(5, 9, ProjectStatus::Completed);
    assert_eq!(view.query_params().len(), 3);
    let sql = view.query_sql();
    assert!(sql.starts_with("INSERT INTO project_history"));
    assert!(sql.contains("changed_by"));
    // Read before the update: only a change that crosses `completed` leaves a row.
    assert!(sql.contains("(p.status = 'completed') <> ($3::project_status = 'completed')"));
}

#[test]
fn project_status_from_string_all_branches() {
    assert_eq!(
        ProjectStatus::from("suspended".to_string()),
        ProjectStatus::Suspended
    );
    assert_eq!(
        ProjectStatus::from("archived".to_string()),
        ProjectStatus::Archived
    );
    assert_eq!(
        ProjectStatus::from("completed".to_string()),
        ProjectStatus::Completed
    );
    assert_eq!(
        ProjectStatus::from("error".to_string()),
        ProjectStatus::Error
    );
    assert_eq!(
        ProjectStatus::from("active".to_string()),
        ProjectStatus::Active
    );
    assert_eq!(
        ProjectStatus::from("whatever".to_string()),
        ProjectStatus::Active
    );
    // MAIR-558: `todo` and `review` used to be read back as `active`.
    assert_eq!(ProjectStatus::from("todo".to_string()), ProjectStatus::Todo);
    assert_eq!(
        ProjectStatus::from("review".to_string()),
        ProjectStatus::Review
    );
}

#[test]
fn project_status_display_all_branches() {
    assert_eq!(ProjectStatus::Todo.to_string(), "todo");
    assert_eq!(ProjectStatus::Active.to_string(), "active");
    assert_eq!(ProjectStatus::Review.to_string(), "review");
    assert_eq!(ProjectStatus::Suspended.to_string(), "suspended");
    assert_eq!(ProjectStatus::Archived.to_string(), "archived");
    assert_eq!(ProjectStatus::Completed.to_string(), "completed");
    assert_eq!(ProjectStatus::Error.to_string(), "error");
}

#[test]
fn project_status_round_trips_through_view() {
    for status in [
        ProjectStatus::Active,
        ProjectStatus::Suspended,
        ProjectStatus::Archived,
        ProjectStatus::Completed,
        ProjectStatus::Error,
    ] {
        let view = UpdateProjectStatusQueryView::new(1, status);
        assert_eq!(view.status(), status);
    }
}

// ---------------------------------------------------------------------------
// tasks
// ---------------------------------------------------------------------------

#[test]
fn create_task_view_accessors() {
    let view = CreateTaskQueryView::new(
        3,
        5,
        "Ma tache",
        "Ma description",
        TaskStatus::InProgress,
        TaskPriority::High,
        Some(chrono::Utc::now()),
        Some(11),
        &[],
    );
    assert_eq!(view.project_id(), 3);
    assert_eq!(view.title(), "Ma tache");
    // No status_id (MAIR-566): the first status of the category; no start date (MAIR-1087).
    assert_eq!(view.query_params().len(), 11);
    assert_eq!(view.query_params()[10].as_text(), "");
    assert_eq!(view.query_params()[7].as_text(), "Ma description");
    assert_eq!(view.query_params()[9].as_option_i32(), None);
    assert_eq!(view.query_params()[8].as_i32(), 5);
    assert!(view.query_sql().contains("INSERT INTO tasks"));
    assert!(view.query_sql().contains("project_members"));
}

#[test]
fn create_task_view_without_optionals() {
    let view = CreateTaskQueryView::new(
        1,
        2,
        "T",
        "",
        TaskStatus::Todo,
        TaskPriority::Low,
        None,
        None,
        &[],
    );
    assert_eq!(view.title(), "T");
    assert_eq!(view.query_params().len(), 11);
    assert_eq!(view.query_params()[6].as_text(), r#"{"fields":[]}"#);
    let view = view.with_status_id(Some(7));
    assert_eq!(view.query_params()[9].as_option_i32(), Some(7));
    let start = chrono::DateTime::parse_from_rfc3339("2026-10-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let view = view.with_start_date(Some(start));
    assert_eq!(
        view.query_params()[10].as_text(),
        "2026-10-01T00:00:00+00:00"
    );
    assert!(view.query_sql().contains("NULLIF($11, '')::timestamptz"));
}

#[test]
fn task_status_from_string_all_branches() {
    assert_eq!(TaskStatus::from("todo".to_string()), TaskStatus::Todo);
    assert_eq!(
        TaskStatus::from("in_progress".to_string()),
        TaskStatus::InProgress
    );
    assert_eq!(
        TaskStatus::from("completed".to_string()),
        TaskStatus::Completed
    );
    assert_eq!(TaskStatus::from("nope".to_string()), TaskStatus::Error);
}

#[test]
fn task_status_display_all_branches() {
    assert_eq!(TaskStatus::Todo.to_string(), "todo");
    assert_eq!(TaskStatus::InProgress.to_string(), "in_progress");
    assert_eq!(TaskStatus::Completed.to_string(), "completed");
    assert_eq!(TaskStatus::Error.to_string(), "error");
}

#[test]
fn task_priority_from_string_all_branches() {
    assert_eq!(TaskPriority::from("low".to_string()), TaskPriority::Low);
    assert_eq!(
        TaskPriority::from("medium".to_string()),
        TaskPriority::Medium
    );
    assert_eq!(TaskPriority::from("high".to_string()), TaskPriority::High);
    assert_eq!(TaskPriority::from("???".to_string()), TaskPriority::Error);
}

#[test]
fn task_priority_display_all_branches() {
    assert_eq!(TaskPriority::Low.to_string(), "low");
    assert_eq!(TaskPriority::Medium.to_string(), "medium");
    assert_eq!(TaskPriority::High.to_string(), "high");
    assert_eq!(TaskPriority::Error.to_string(), "error");
}

#[test]
fn delete_task_view_accessors() {
    let view = DeleteTaskQueryView::new(8);
    assert_eq!(view.task_id(), 8);
    assert_eq!(view.query_params().len(), 1);
    assert!(view.query_sql().contains("DELETE FROM tasks"));
}

#[test]
fn get_project_tasks_view_accessors() {
    let view = GetProjectTasksQueryView::new(12, 100, 0);
    assert_eq!(view.project_id(), 12);
    assert_eq!(view.query_params().len(), 3);
    assert!(view.query_sql().contains("FROM tasks WHERE project_id"));
    assert!(view.query_sql().contains("description"));
}

#[test]
fn patch_task_view_accessors() {
    let due = chrono::DateTime::parse_from_rfc3339("2024-01-02T03:04:05Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let fields = [DynamicTaskField {
        label: "Budget".to_string(),
        task_type: FieldType::Select,
        fields_options: vec![],
    }];
    let view = PatchTaskQueryView::new(
        4,
        99,
        3,
        TaskChanges {
            title: Some("nouveau titre"),
            description: Some(""),
            status: Some(TaskStatus::Completed),
            status_id: Some(31),
            priority: Some(TaskPriority::Medium),
            due_date: Some(due),
            start_date: Some(Some(due)),
            assigned_to: Some(Some(7)),
            fields: Some(&fields),
        },
    );
    assert_eq!(view.task_id(), 99);
    assert_eq!(view.project_id(), 4);
    assert_eq!(view.query_params().len(), 15);
    assert!(view.query_params()[6].as_bool());
    assert_eq!(view.query_params()[7].as_option_i32(), Some(7));
    // An empty description is a change (it clears the description), not an absence.
    assert!(view.query_params()[8].as_bool());
    assert_eq!(view.query_params()[9].as_text(), "");
    assert!(view.query_params()[10].as_text().contains("Budget"));
    assert_eq!(view.query_params()[11].as_i32(), 3);
    assert!(view.query_sql().contains("UPDATE tasks SET"));
    assert!(view.query_sql().contains("updated_by = $12"));
    // MAIR-566: the status among the project's statuses.
    assert_eq!(view.query_params()[12].as_option_i32(), Some(31));
    // MAIR-1087: the start date, given.
    assert!(view.query_params()[13].as_bool());
    assert_eq!(
        view.query_params()[14].as_text(),
        "2024-01-02T03:04:05+00:00"
    );
    assert!(view.query_sql().contains("start_date = CASE WHEN $14"));
}

#[test]
fn patch_task_view_distinguishes_absent_and_cleared_assignee() {
    let absent = PatchTaskQueryView::new(1, 2, 3, TaskChanges::default());
    let cleared = PatchTaskQueryView::new(
        1,
        2,
        3,
        TaskChanges {
            assigned_to: Some(None),
            ..TaskChanges::default()
        },
    );
    assert!(!absent.query_params()[6].as_bool());
    assert!(!absent.query_params()[8].as_bool());
    assert_eq!(absent.query_params()[10].as_text(), "");
    assert!(cleared.query_params()[6].as_bool());
    assert_eq!(cleared.query_params()[7].as_option_i32(), None);
    // MAIR-1087: an absent start date is kept, a `null` one is cleared.
    assert!(!absent.query_params()[13].as_bool());
    let no_start = PatchTaskQueryView::new(
        1,
        2,
        3,
        TaskChanges {
            start_date: Some(None),
            ..TaskChanges::default()
        },
    );
    assert!(no_start.query_params()[13].as_bool());
    assert_eq!(no_start.query_params()[14].as_text(), "");
}

#[test]
fn task_dto_deserializes_with_all_fields() {
    let json = r#"{
        "id": 1,
        "title": "T",
        "status": "todo",
        "priority": "high",
        "created_at": "2024-01-01T00:00:00",
        "assigned_to": 5,
        "due_date": "2024-02-03T04:05:06+00:00",
        "custom_fields": {
            "col": {"label": "L", "task_type": "date", "fields_options": []}
        }
    }"#;
    let task: Task = serde_json::from_str(json).unwrap();
    assert_eq!(task.id(), 1);
    assert_eq!(task.title(), "T");
    assert_eq!(task.status(), "todo");
    assert_eq!(task.priority(), "high");
    assert_eq!(task.created_at(), Some("2024-01-01T00:00:00"));
    assert_eq!(task.assigned_to(), Some(5));
    assert_eq!(
        task.due_date().map(|d| d.to_rfc3339()),
        Some("2024-02-03T04:05:06+00:00".to_string())
    );
    assert_eq!(task.fields().len(), 1);
    assert_eq!(task.fields()[0].task_type, FieldType::Date);
}

#[test]
fn task_fields_read_the_ordered_list_and_ignore_collaboration_entries() {
    let task: Task = serde_json::from_str(
        r#"{"id":3,"title":"T","status":"todo","priority":"low","custom_fields":{
            "fields":[
                {"label":"Date","task_type":"date","fields_options":[]},
                {"label":"Urgent","task_type":"select","fields_options":[]},
                {"label":"bad"}
            ],
            "comments":[{"id":"comment-1"}],
            "history":[]
        }}"#,
    )
    .unwrap();
    assert_eq!(
        task.fields()
            .iter()
            .map(|field| field.label.as_str())
            .collect::<Vec<_>>(),
        vec!["Date", "Urgent"]
    );
}

#[test]
fn task_dto_deserializes_with_missing_optionals() {
    let task: Task =
        serde_json::from_str(r#"{"id":2,"title":"T","status":"todo","priority":"low"}"#).unwrap();
    assert_eq!(task.created_at(), None);
    assert_eq!(task.assigned_to(), None);
    assert_eq!(task.due_date(), None);
    assert!(task.fields().is_empty());
}

#[test]
fn field_type_deserialization() {
    assert_eq!(
        serde_json::from_str::<FieldType>(r#""date""#).unwrap(),
        FieldType::Date
    );
    assert_eq!(
        serde_json::from_str::<FieldType>(r#""checkbox""#).unwrap(),
        FieldType::Checkbox
    );
    assert_eq!(
        serde_json::from_str::<FieldType>(r#""select""#).unwrap(),
        FieldType::Select
    );
    // tout type inconnu retombe sur `Unknown` (`#[serde(other)]`)
    assert_eq!(
        serde_json::from_str::<FieldType>(r#""radio""#).unwrap(),
        FieldType::Unknown
    );
}

// ---------------------------------------------------------------------------
// tasks / history
// ---------------------------------------------------------------------------

fn history_row(action: &str, changes: Option<serde_json::Value>) -> TaskHistoryRow {
    TaskHistoryRow {
        id: 8,
        action: action.to_string(),
        label: None,
        changes,
        old_status: Some("todo".to_string()),
        new_status: Some("in_progress".to_string()),
        author_id: Some(42),
        author_name: Some("Jean Dupont".to_string()),
        created_at: "2026-09-15T10:04:00.000Z".to_string(),
        assignee_names: None,
    }
}

#[test]
fn history_labels_are_generated_from_action_and_changes() {
    let created: TaskHistoryEntry = history_row("task_created", None).into();
    assert_eq!(created.id, "history-8");
    assert_eq!(created.label, "Tâche créée");
    assert!(created.details.is_empty());
    assert_eq!(created.author.id, "user-42");
    assert_eq!(created.author.name, "Jean Dupont");

    // An entry older than MAIR-566: the categories, in French.
    let status: TaskHistoryEntry = history_row("status_changed", None).into();
    assert_eq!(status.label, "Statut : À faire → En cours");

    // The project statuses win over the categories.
    let named: TaskHistoryEntry = history_row(
        "status_changed",
        Some(serde_json::json!({
            "status": { "from": "todo", "to": "completed" },
            "status_name": { "from": "Nouveau", "to": "Publié" }
        })),
    )
    .into();
    assert_eq!(named.label, "Statut : Nouveau → Publié");
    assert_eq!(named.details[0].from.as_deref(), Some("Nouveau"));

    let updated: TaskHistoryEntry = history_row(
        "task_updated",
        Some(serde_json::json!({
            "fields": { "from": [], "to": [] },
            "title": { "from": "A", "to": "B" }
        })),
    )
    .into();
    assert_eq!(
        updated.label,
        "Titre : « A » → « B » · Champs personnalisés modifiés"
    );
}

/// MAIR-1418 (ATP F31): the label of a change gives the field in French with its old and new
/// values, and `details` lists them one by one.
#[test]
fn mair_1418_history_labels_give_the_old_and_new_values_in_french() {
    let mut row = history_row(
        "task_updated",
        Some(serde_json::json!({
            "priority": { "from": "medium", "to": "high" },
            "due_date": { "from": "2026-10-12T00:00:00Z", "to": "2026-10-30T00:00:00Z" },
            "start_date": { "from": null, "to": "2026-10-01T00:00:00" },
            "assigned_to": { "from": 12, "to": 13 },
            "description": { "from": "Old", "to": "New" }
        })),
    );
    row.assignee_names = Some(serde_json::json!({ "from": "Jean Dupont", "to": null }));
    let entry: TaskHistoryEntry = row.into();
    assert_eq!(
        entry.label,
        "Description modifiée · Priorité : Moyenne → Haute · Date de début : aucune → 01/10/2026 \
         · Échéance : 12/10/2026 → 30/10/2026 · Responsable : Jean Dupont → Agent n° 13"
    );
    let details: Vec<(&str, &str, Option<&str>, Option<&str>)> = entry
        .details
        .iter()
        .map(|change| {
            (
                change.field.as_str(),
                change.label.as_str(),
                change.from.as_deref(),
                change.to.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        details,
        vec![
            ("description", "Description", None, None),
            ("priority", "Priorité", Some("Moyenne"), Some("Haute")),
            ("start_date", "Date de début", None, Some("01/10/2026")),
            (
                "due_date",
                "Échéance",
                Some("12/10/2026"),
                Some("30/10/2026")
            ),
            (
                "assigned_to",
                "Responsable",
                Some("Jean Dupont"),
                Some("Agent n° 13")
            ),
        ]
    );
    // The raw values stay in `changes`.
    assert_eq!(
        entry.changes.unwrap()["priority"],
        serde_json::json!({ "from": "medium", "to": "high" })
    );

    // Unassigned, and a change of nothing tracked.
    let unassigned: TaskHistoryEntry = history_row(
        "task_updated",
        Some(serde_json::json!({ "assigned_to": { "from": 12, "to": null } })),
    )
    .into();
    assert_eq!(unassigned.label, "Responsable : Agent n° 12 → personne");
    let nothing: TaskHistoryEntry = history_row("task_updated", Some(serde_json::json!({}))).into();
    assert_eq!(nothing.label, "Tâche modifiée");
    assert!(nothing.details.is_empty());
}

#[test]
fn history_keeps_a_migrated_label_and_signs_system_writes() {
    let mut row = history_row("task_updated", None);
    row.label = Some("Budget revised".to_string());
    row.author_id = None;
    row.author_name = None;
    let entry: TaskHistoryEntry = row.into();
    assert_eq!(entry.label, "Budget revised");
    assert_eq!(entry.author.id, "system");
    assert_eq!(entry.author.name, "System");
}

// ---------------------------------------------------------------------------
// users (appartenance à un projet)
// ---------------------------------------------------------------------------

#[test]
fn add_user_to_project_view_accessors() {
    let view = AddUserToProjectQueryView::new(2, 3);
    assert_eq!(view.project_id(), 2);
    assert_eq!(view.user_id(), 3);
    // MAIR-1088: no role given = the default `contributor`.
    assert_eq!(view.query_params().len(), 3);
    assert_eq!(view.query_params()[2].as_text(), "");
    assert!(view.query_sql().contains("INSERT INTO project_members"));
    let reader = view.with_role(Some("reader"));
    assert_eq!(reader.query_params()[2].as_text(), "reader");
}

#[test]
fn mair_1088_a_role_change_invalidates_the_projects_list() {
    use project_api::database::users::member_role::view::{
        IsProjectOwnerQueryView, SetMemberRoleQueryView,
    };
    let change = SetMemberRoleQueryView::new(2, 3, "manager");
    assert_eq!(change.query_params()[2].as_text(), "manager");
    assert_eq!(change.invalidated_read_caches(), ["projects"]);
    assert!(IsProjectOwnerQueryView::new(2, 3)
        .invalidated_read_caches()
        .is_empty());
}

#[test]
fn get_project_users_view_accessors() {
    let view = GetProjectUsersQueryView::new(15, 100, 0);
    assert_eq!(view.project_id(), 15);
    assert_eq!(view.query_params().len(), 3);
    assert!(view.query_sql().contains("WHERE pm.project_id = $1"));
}

#[test]
fn remove_user_from_project_view_accessors() {
    let view = RemoveUserFromProjectQueryView::new(2, 9);
    assert_eq!(view.project_id(), 2);
    assert_eq!(view.user_id(), 9);
    assert_eq!(view.query_params().len(), 2);
    assert!(view.query_sql().contains("DELETE FROM project_members"));
}

#[test]
fn patch_task_body_with_only_a_status_is_detected() {
    use project_api::endpoints::v1::projects::project_id::tasks::task_id::patch::view::PatchTaskView;

    let status_only: PatchTaskView = serde_json::from_str(r#"{"status":"Completed"}"#).unwrap();
    let with_title: PatchTaskView =
        serde_json::from_str(r#"{"status":"Completed","name":"Renommée"}"#).unwrap();
    let clearing_assignee: PatchTaskView =
        serde_json::from_str(r#"{"status":"Completed","assigned_to":null}"#).unwrap();

    assert!(status_only.only_changes_status());
    assert!(!with_title.only_changes_status());
    assert!(!clearing_assignee.only_changes_status());
    assert_eq!(clearing_assignee.assigned_to, Some(None));
}

// ---------------------------------------------------------------------------
// read cache of the projects list (MAIR-524)
// ---------------------------------------------------------------------------

/// Every write that changes what `GET /projects/` shows (a project, its tasks, which are
/// aggregated in the list, its members) invalidates its read cache; reads and comments do not.
#[test]
fn writes_shown_by_the_projects_list_invalidate_its_read_cache() {
    use project_api::database::project::update::view::UpdateProjectQueryView;
    use project_api::database::project::PROJECTS_READ_CACHE;
    use project_api::database::tasks::collaboration::view::AddTaskCommentQueryView;
    use project_api::database::tasks::get_visible_tasks::view::{
        GetVisibleTasksQueryView, TaskFilters,
    };
    use project_api::database::users::remove_user_from_project::view::UnassignMemberTasksQueryView;

    let projects: &[&str] = &[PROJECTS_READ_CACHE.namespace()];
    assert_eq!(projects, ["projects"]);
    assert_eq!(PROJECTS_READ_CACHE.ttl(), 30);
    fn caches<Q: ApiRequestDto>(view: Q) -> &'static [&'static str] {
        view.invalidated_read_caches()
    }
    let writes: Vec<(&str, &[&str])> = vec![
        (
            "create project",
            caches(CreateProjectQueryView::new("Titre", None, 1)),
        ),
        (
            "update project",
            caches(UpdateProjectQueryView::new(1, Some("Titre"), None, None)),
        ),
        (
            "set project group",
            caches(
                project_api::database::project::group::view::SetProjectGroupQueryView::new(1, None),
            ),
        ),
        (
            "close project",
            caches(UpdateProjectStatusQueryView::new(
                1,
                ProjectStatus::Completed,
            )),
        ),
        ("delete project", caches(DeleteProjectQueryView::new(1))),
        (
            "create task",
            caches(CreateTaskQueryView::new(
                1,
                1,
                "Tâche",
                "",
                TaskStatus::Todo,
                TaskPriority::Medium,
                None,
                None,
                &[],
            )),
        ),
        (
            "patch task",
            caches(PatchTaskQueryView::new(1, 2, 3, TaskChanges::default())),
        ),
        ("delete task", caches(DeleteTaskQueryView::new(1))),
        ("add member", caches(AddUserToProjectQueryView::new(1, 2))),
        (
            "remove member",
            caches(RemoveUserFromProjectQueryView::new(1, 2)),
        ),
        (
            "unassign member",
            caches(UnassignMemberTasksQueryView::new(1, 2, 3)),
        ),
        (
            "set project responsible",
            caches(
                project_api::database::project::update::view::SetProjectResponsibleQueryView::new(
                    1,
                    Some(2),
                ),
            ),
        ),
    ];
    for (name, invalidated) in &writes {
        assert_eq!(*invalidated, projects, "{name}");
    }

    let untouched: Vec<(&str, &[&str])> = vec![
        ("list projects", caches(GetProjectsQueryView::new(1, 10, 0))),
        (
            "list tasks",
            caches(GetVisibleTasksQueryView::new(
                1,
                &TaskFilters::default(),
                10,
                0,
            )),
        ),
        (
            "comment",
            caches(AddTaskCommentQueryView::new(1, 2, 3, "Vu")),
        ),
    ];
    for (name, invalidated) in &untouched {
        assert!(invalidated.is_empty(), "{name}");
    }
}

/// The cross-project task list runs one statement per variant: the assignee is a parameter only
/// when filtered on, and archived tasks are only read when `completed` is asked for.
#[test]
fn visible_tasks_view_picks_its_statement_from_the_filters() {
    use project_api::database::tasks::get_visible_tasks::view::{
        GetVisibleTasksQueryView, TaskFilters,
    };

    let all = GetVisibleTasksQueryView::new(4, &TaskFilters::default(), 20, 40);
    assert_eq!(all.user_id(), 4);
    assert_eq!(all.query_params().len(), 6);
    assert!(all.query_sql().contains("t.archived_at IS NULL"));
    assert!(!all.query_sql().contains("$7"));

    let mine = GetVisibleTasksQueryView::new(
        4,
        &TaskFilters {
            assigned_to: Some(42),
            ..TaskFilters::default()
        },
        20,
        0,
    );
    assert_eq!(mine.query_params().len(), 7);
    assert!(mine
        .query_sql()
        .contains("t.assigned_to = $7 AND t.archived_at IS NULL"));

    let completed = GetVisibleTasksQueryView::new(
        4,
        &TaskFilters {
            statuses: vec!["completed"],
            ..TaskFilters::default()
        },
        20,
        0,
    );
    assert!(!completed.query_sql().contains("t.archived_at IS NULL"));
}
