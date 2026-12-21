//! MAIR-1501: the closure and the reopening of a project are recorded with their author and date
//! (`project_history`) and listed in its activity, next to the comments and the task history.

use serde_json::{json, Value};

use super::access::scenario;
use super::{get, json, patch, status, TestContext};
use crate::init_app;

fn entries<'a>(page: &'a Value, kind: &str) -> Vec<&'a Value> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == kind)
        .collect()
}

#[actix_web::test]
async fn mair_1501_the_activity_shows_who_closed_and_reopened_the_project_and_when() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let s = scenario(&ctx, &app).await;
    let activity = format!("{}activity/", s.project());

    // Nothing before the closure: only the creation of the scenario's task.
    let page = json(&app, get(&activity, s.member)).await;
    assert_eq!(page["total"], 1, "{page}");

    let close = patch(&format!("{}close", s.project()), s.manager, json!({}));
    assert_eq!(status(&app, close).await, 200);
    let page = json(&app, get(&activity, s.member)).await;
    assert_eq!(page["total"], 2, "{page}");
    let closed = entries(&page, "project_closed");
    assert_eq!(closed.len(), 1, "{page}");
    assert_eq!(closed[0]["author_id"], s.manager);
    assert!(closed[0]["author_name"]
        .as_str()
        .is_some_and(|n| !n.is_empty()));
    assert_eq!(closed[0]["label"], "Projet clôturé");
    assert!(closed[0]["task_id"].is_null() && closed[0]["task_title"].is_null());
    assert!(closed[0]["created_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(page["items"][0]["kind"], "project_closed", "newest first");

    // Closing a closed project is idempotent and records nothing more.
    let again = patch(&format!("{}close", s.project()), s.manager, json!({}));
    assert_eq!(status(&app, again).await, 200);
    let page = json(&app, get(&activity, s.member)).await;
    assert_eq!(entries(&page, "project_closed").len(), 1, "{page}");

    // A member cannot close it: refused, and nothing is recorded.
    let refused = patch(&format!("{}close", s.project()), s.member, json!({}));
    assert_eq!(status(&app, refused).await, 403);

    // The reopening is a PATCH with a status alone.
    let reopen = patch(&s.project(), s.manager, json!({ "status": "Review" }));
    assert_eq!(status(&app, reopen).await, 204);
    let page = json(&app, get(&activity, s.member)).await;
    assert_eq!(page["total"], 3, "{page}");
    let reopened = entries(&page, "project_reopened");
    assert_eq!(reopened.len(), 1, "{page}");
    assert_eq!(reopened[0]["author_id"], s.manager);
    assert_eq!(reopened[0]["label"], "Projet rouvert");
    assert_eq!(page["items"][0]["kind"], "project_reopened", "newest first");
    assert_eq!(entries(&page, "project_closed").len(), 1);

    // Moving an open project between two open statuses is neither a closure nor a reopening.
    let moved = patch(&s.project(), s.manager, json!({ "status": "Active" }));
    assert_eq!(status(&app, moved).await, 204);
    let page = json(&app, get(&activity, s.member)).await;
    assert_eq!(page["total"], 3, "{page}");

    // Closing through the PATCH is recorded as well.
    let closed_by_patch = patch(&s.project(), s.manager, json!({ "status": "Completed" }));
    assert_eq!(status(&app, closed_by_patch).await, 204);
    let page = json(&app, get(&activity, s.member)).await;
    assert_eq!(entries(&page, "project_closed").len(), 2, "{page}");
    assert_eq!(page["total"], 4, "{page}");
}
