use crate::common::get_smart_db;
use project_api::database::project::create::view::CreateProjectQueryView;
use project_api::database::project::update_status::view::{
    ProjectStatus, UpdateProjectStatusQueryView,
};

async fn create_project(db: &mairie360_api_lib::smart_db::SmartDatabase) -> u64 {
    let view = CreateProjectQueryView::new("Test Project", Some("Test Description"), 1);
    let result = db.fetch_scalar::<i32, _>(&view).await;
    assert!(
        result.is_ok(),
        "Expected result to be Ok, got: {:?}",
        result
    );
    result.unwrap() as u64
}

#[tokio::test]
async fn test_update_project_status_to_suspended_success() {
    let db = get_smart_db().await;
    let project_id = create_project(&db).await;

    let view = UpdateProjectStatusQueryView::new(project_id, ProjectStatus::Suspended);
    let result = db.execute(view).await;

    assert!(
        result.is_ok(),
        "Expected result to be Ok, got: {:?}",
        result
    );
}

#[tokio::test]
async fn test_update_project_status_to_active_success() {
    let db = get_smart_db().await;
    let project_id = create_project(&db).await;

    let view = UpdateProjectStatusQueryView::new(project_id, ProjectStatus::Active);
    let result = db.execute(view).await;

    assert!(
        result.is_ok(),
        "Expected result to be Ok, got: {:?}",
        result
    );
}

#[tokio::test]
async fn test_update_project_status_to_completed_success() {
    let db = get_smart_db().await;
    let project_id = create_project(&db).await;

    let view = UpdateProjectStatusQueryView::new(project_id, ProjectStatus::Completed);
    let result = db.execute(view).await;

    assert!(
        result.is_ok(),
        "Expected result to be Ok, got: {:?}",
        result
    );
}

#[tokio::test]
async fn test_update_project_status_unknown_status_error() {
    let db = get_smart_db().await;
    let project_id = create_project(&db).await;

    let view = UpdateProjectStatusQueryView::new(project_id, ProjectStatus::Error);
    let result = db.execute(view).await;

    assert!(
        result.is_err(),
        "Expected result to be Err, got: {:?}",
        result
    );
}

mod mair_1501 {
    use super::*;
    use project_api::database::activity::view::{ActivityRow, GetProjectActivityQueryView};
    use project_api::database::paged::PagedRows;
    use project_api::database::project::update_status::view::RecordProjectStatusChangeQueryView;

    async fn change(db: &mairie360_api_lib::smart_db::SmartDatabase, id: u64, to: ProjectStatus) {
        db.execute(RecordProjectStatusChangeQueryView::new(id, 1, to))
            .await
            .unwrap();
        db.execute(UpdateProjectStatusQueryView::new(id, to))
            .await
            .unwrap();
    }

    async fn feed(db: &mairie360_api_lib::smart_db::SmartDatabase, id: u64) -> Vec<ActivityRow> {
        let page: PagedRows<ActivityRow> = db
            .fetch_one(&GetProjectActivityQueryView::new(id, 100, 0))
            .await
            .unwrap();
        page.items
    }

    #[tokio::test]
    async fn mair_1501_closing_and_reopening_leave_one_signed_dated_row_each() {
        let db = get_smart_db().await;
        let id = create_project(&db).await;

        change(&db, id, ProjectStatus::Suspended).await; // open -> open: nothing
        assert!(feed(&db, id).await.is_empty());
        change(&db, id, ProjectStatus::Completed).await;
        change(&db, id, ProjectStatus::Completed).await; // already closed: nothing
        change(&db, id, ProjectStatus::Active).await;
        change(&db, id, ProjectStatus::Review).await; // open -> open: nothing

        let rows = feed(&db, id).await;
        let kinds: Vec<&str> = rows.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, ["project_reopened", "project_closed"], "{rows:?}");
        for row in &rows {
            assert_eq!(row.author_id, Some(1));
            assert!(row.author_name.is_some());
            assert_eq!((row.task_id, row.message.as_ref()), (None, None));
            assert!(row.created_at.ends_with('Z'));
        }
        assert_eq!(rows[1].old_status.as_deref(), Some("suspended"));
        assert_eq!(rows[1].new_status.as_deref(), Some("completed"));
        assert_eq!(rows[0].old_status.as_deref(), Some("completed"));
        assert_eq!(rows[0].new_status.as_deref(), Some("active"));
    }
}
