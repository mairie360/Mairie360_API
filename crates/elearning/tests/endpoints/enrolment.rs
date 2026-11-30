//! MAIR-395: enrolment, unenrolment and the learner list, seen from the admin
//! routes.

use actix_web::http::StatusCode;
use actix_web::test::{self, TestRequest};
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;

use crate::endpoints::{jwt_for, TestContext};
use crate::queries::fixtures::{create_course, create_user, enrol};
use crate::{init_app, status_of};

fn admin_jwt() -> String {
    jwt_for(*ADMIN_ID.get().expect("Admin ID missing"))
}

#[actix_web::test]
async fn enrolling_an_unknown_user_or_in_an_unknown_formation_is_404() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let jwt = admin_jwt();
    let agent_id = create_user(ctx.db()).await;
    let course_id = create_course(ctx.db(), "RGPD", "Comprendre le RGPD").await;

    let req = TestRequest::post()
        .uri(&format!("/api/v1/admin/elearning/formations/{course_id}/"))
        .insert_header(("Authorization", jwt.as_str()))
        .set_json(serde_json::json!({ "user_id": 999_999 }));
    assert_eq!(status_of!(app, req), StatusCode::NOT_FOUND);

    let req = TestRequest::post()
        .uri("/api/v1/admin/elearning/formations/999999/")
        .insert_header(("Authorization", jwt.as_str()))
        .set_json(serde_json::json!({ "user_id": agent_id }));
    assert_eq!(status_of!(app, req), StatusCode::NOT_FOUND);

    // Enrolling twice is idempotent.
    for _ in 0..2 {
        let req = TestRequest::post()
            .uri(&format!("/api/v1/admin/elearning/formations/{course_id}/"))
            .insert_header(("Authorization", jwt.as_str()))
            .set_json(serde_json::json!({ "user_id": agent_id }));
        assert_eq!(status_of!(app, req), StatusCode::OK);
    }
}

#[actix_web::test]
async fn unenrolling_twice_answers_404_the_second_time() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let jwt = admin_jwt();
    let agent_id = create_user(ctx.db()).await;
    let course_id = create_course(ctx.db(), "RGPD", "Comprendre le RGPD").await;
    enrol(ctx.db(), agent_id, course_id).await;
    let uri = format!("/api/v1/admin/elearning/users/{agent_id}/{course_id}/");

    let req = TestRequest::delete()
        .uri(&uri)
        .insert_header(("Authorization", jwt.as_str()));
    assert_eq!(status_of!(app, req), StatusCode::NO_CONTENT);

    let req = TestRequest::delete()
        .uri(&uri)
        .insert_header(("Authorization", jwt.as_str()));
    assert_eq!(status_of!(app, req), StatusCode::NOT_FOUND);

    let req = TestRequest::delete()
        .uri(&format!("/api/v1/admin/elearning/users/{agent_id}/999999/"))
        .insert_header(("Authorization", jwt.as_str()));
    assert_eq!(status_of!(app, req), StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn user_list_is_paginated() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let jwt = admin_jwt();
    for _ in 0..3 {
        create_user(ctx.db()).await;
    }

    let req = TestRequest::get()
        .uri("/api/v1/admin/elearning/users/?limit=2")
        .insert_header(("Authorization", jwt.as_str()))
        .to_request();
    let body: serde_json::Value = test::call_and_read_body_json(&app, req).await;
    assert_eq!(body["users"].as_array().expect("users array").len(), 2);

    let req = TestRequest::get()
        .uri("/api/v1/admin/elearning/users/?offset=1000000")
        .insert_header(("Authorization", jwt.as_str()))
        .to_request();
    let body: serde_json::Value = test::call_and_read_body_json(&app, req).await;
    assert!(body["users"].as_array().expect("users array").is_empty());

    let req = TestRequest::get()
        .uri("/api/v1/admin/elearning/users/?limit=abc")
        .insert_header(("Authorization", jwt.as_str()));
    assert_eq!(status_of!(app, req), StatusCode::BAD_REQUEST);
}

/// MAIR-243: the enrolment body goes through the shared `ValidatedJson` extractor, so a bad body
/// is a `400` naming the field (it used to reach Postgres, where an id above `INTEGER` was a 500).
#[actix_web::test]
async fn enrolling_with_an_invalid_body_is_400_naming_the_field() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let jwt = admin_jwt();
    let course_id = create_course(ctx.db(), "RGPD", "Comprendre le RGPD").await;
    let uri = format!("/api/v1/admin/elearning/formations/{course_id}/");

    for user_id in [0_u64, 2_147_483_648] {
        let req = TestRequest::post()
            .uri(&uri)
            .insert_header(("Authorization", jwt.as_str()))
            .set_json(serde_json::json!({ "user_id": user_id }));
        let resp = test::call_service(&app, req.to_request()).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "user_id {user_id}");
        let body = test::read_body(resp).await;
        assert!(
            String::from_utf8_lossy(&body).contains("Invalid `user_id`"),
            "user_id {user_id}: {body:?}"
        );
    }

    // A missing field, an unknown one next to a valid id, and a wrong type: each is a 400 that
    // names the field.
    for (body, field) in [
        (serde_json::json!({}), "missing field `user_id`"),
        (serde_json::json!({ "user": 1 }), "unknown field"),
        (
            serde_json::json!({ "user_id": 1, "unexpected": true }),
            "unknown field",
        ),
        (serde_json::json!({ "user_id": "abc" }), "user_id"),
        (serde_json::json!({ "user_id": null }), "user_id"),
    ] {
        let req = TestRequest::post()
            .uri(&uri)
            .insert_header(("Authorization", jwt.as_str()))
            .set_json(&body);
        let resp = test::call_service(&app, req.to_request()).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{body}");
        let text = String::from_utf8_lossy(&test::read_body(resp).await).into_owned();
        assert!(text.contains(field), "{body}: {text}");
    }
}
