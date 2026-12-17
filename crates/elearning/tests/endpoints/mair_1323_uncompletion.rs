//! MAIR-1323: a learner un-completes a module ticked by mistake with
//! `PATCH /api/v1/formations/{formation_id}/{module_id}/` and the body `{ "completed": false }`.
//! Only that module changes, a completed formation goes back in progress and its certificate is
//! no longer available; the same 403 / 404 as the completion apply.

use actix_web::http::StatusCode;
use actix_web::test::{self, TestRequest};
use serde_json::{json, Value};

use crate::endpoints::{jwt_for, TestContext};
use crate::queries::fixtures::{complete, create_course, create_module, create_user, enrol};
use crate::{init_app, status_of};

struct Course {
    id: i32,
    first: i32,
    second: i32,
}

async fn completed_course(ctx: &TestContext, agent: i32) -> Course {
    let id = create_course(ctx.db(), "Ticked by mistake", "Description").await;
    let first = create_module(ctx.db(), id, "Module 1", "Contenu", 1).await;
    let second = create_module(ctx.db(), id, "Module 2", "Contenu", 2).await;
    enrol(ctx.db(), agent, id).await;
    complete(ctx.db(), agent, id, first).await;
    complete(ctx.db(), agent, id, second).await;
    Course { id, first, second }
}

fn patch(uri: &str, user: i32, body: Option<Value>) -> TestRequest {
    let req = TestRequest::patch()
        .uri(uri)
        .insert_header(("Authorization", jwt_for(user)));
    match body {
        Some(body) => req.set_json(body),
        None => req,
    }
}

#[actix_web::test]
async fn mair_1323_unticking_a_module_only_uncompletes_it_and_reopens_the_formation() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let agent = create_user(ctx.db()).await;
    let course = completed_course(&ctx, agent).await;
    let certificate = format!("/api/v1/formations/{}/certificate/", course.id);
    let req = TestRequest::get()
        .uri(&certificate)
        .insert_header(("Authorization", jwt_for(agent)));
    assert_eq!(status_of!(app, req), StatusCode::OK);

    let first = format!("/api/v1/formations/{}/{}/", course.id, course.first);
    let req = patch(&first, agent, Some(json!({ "completed": false })));
    assert_eq!(status_of!(app, req), StatusCode::OK);

    let req = TestRequest::get()
        .uri(&format!("/api/v1/formations/{}/", course.id))
        .insert_header(("Authorization", jwt_for(agent)))
        .to_request();
    let body: Value = test::call_and_read_body_json(&app, req).await;
    let modules = body["modules"].as_array().expect("modules");
    let state = |id: i32| {
        modules
            .iter()
            .find(|module| module["id"] == id)
            .map(|module| module["completed"].clone())
    };
    assert_eq!(state(course.first), Some(Value::Bool(false)), "{body}");
    assert_eq!(state(course.second), Some(Value::Bool(true)), "{body}");

    // The formation is no longer completed: no certificate until it is completed again.
    let req = TestRequest::get()
        .uri(&certificate)
        .insert_header(("Authorization", jwt_for(agent)));
    assert_ne!(status_of!(app, req), StatusCode::OK);

    // Idempotent: un-completing it again answers 200 and changes nothing.
    let req = patch(&first, agent, Some(json!({ "completed": false })));
    assert_eq!(status_of!(app, req), StatusCode::OK);

    // Completing it again (no body, as before) completes the formation again.
    let req = patch(&first, agent, None);
    assert_eq!(status_of!(app, req), StatusCode::OK);
    let req = TestRequest::get()
        .uri(&certificate)
        .insert_header(("Authorization", jwt_for(agent)));
    assert_eq!(status_of!(app, req), StatusCode::OK);

    // The explicit body `{ "completed": true }` completes too.
    let req = patch(&first, agent, Some(json!({ "completed": true })));
    assert_eq!(status_of!(app, req), StatusCode::OK);
}

#[actix_web::test]
async fn mair_1323_unticking_keeps_the_access_checks_and_refuses_a_bad_body() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let agent = create_user(ctx.db()).await;
    let stranger = create_user(ctx.db()).await;
    let course = completed_course(&ctx, agent).await;
    let other = create_course(ctx.db(), "Other", "Description").await;
    let foreign = create_module(ctx.db(), other, "Module X", "Contenu", 1).await;
    let first = format!("/api/v1/formations/{}/{}/", course.id, course.first);
    let untick = Some(json!({ "completed": false }));

    let req = TestRequest::patch()
        .uri(&first)
        .set_json(json!({ "completed": false }));
    assert_eq!(status_of!(app, req), StatusCode::UNAUTHORIZED);
    // Not enrolled: 403, and the agent's progress is untouched.
    let req = patch(&first, stranger, untick.clone());
    assert_eq!(status_of!(app, req), StatusCode::FORBIDDEN);
    // A module of another formation: 404.
    let req = patch(
        &format!("/api/v1/formations/{}/{}/", course.id, foreign),
        agent,
        untick.clone(),
    );
    assert_eq!(status_of!(app, req), StatusCode::NOT_FOUND);
    // A body that is not `{ "completed": bool }`: 400, nothing written.
    for body in [
        json!({ "completed": "no" }),
        json!({ "done": false }),
        json!([]),
    ] {
        let req = patch(&first, agent, Some(body));
        assert_eq!(status_of!(app, req), StatusCode::BAD_REQUEST);
    }
    let req = TestRequest::get()
        .uri(&format!("/api/v1/formations/{}/certificate/", course.id))
        .insert_header(("Authorization", jwt_for(agent)));
    assert_eq!(status_of!(app, req), StatusCode::OK);
}
