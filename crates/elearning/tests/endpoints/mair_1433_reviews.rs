//! MAIR-1433: the written reviews of a formation: publishing needs an enrolment and a completion,
//! reading needs an enrolment, a review replaces the caller's previous one.

use actix_web::http::StatusCode;
use actix_web::test::{self, TestRequest};
use serde_json::{json, Value};

use crate::endpoints::{jwt_for, TestContext};
use crate::queries::fixtures::{complete, create_course, create_module, create_user, enrol};
use crate::{init_app, status_of};

#[actix_web::test]
async fn a_review_needs_an_enrolment_a_completion_and_a_valid_body_and_is_listed_to_the_enrolled() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let course = create_course(ctx.db(), "Avis écrits", "Description").await;
    let module = create_module(ctx.db(), course, "Module 1", "Contenu", 1).await;
    let agent = create_user(ctx.db()).await;
    let outsider = create_user(ctx.db()).await;
    let uri = format!("/api/v1/formations/{course}/reviews/");
    let publish = |user: i32, body: Value| {
        TestRequest::post()
            .uri(&uri)
            .insert_header(("Authorization", jwt_for(user)))
            .set_json(body)
    };
    let read = |user: i32| {
        TestRequest::get()
            .uri(&uri)
            .insert_header(("Authorization", jwt_for(user)))
    };
    let review = json!({ "rating": 4, "comment": "Formation claire et utile." });

    // No session, no enrolment, an unknown formation.
    let anonymous = TestRequest::post().uri(&uri).set_json(review.clone());
    assert_eq!(status_of!(app, anonymous), StatusCode::UNAUTHORIZED);
    assert_eq!(
        status_of!(app, TestRequest::get().uri(&uri)),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status_of!(app, publish(agent, review.clone())),
        StatusCode::FORBIDDEN
    );
    assert_eq!(status_of!(app, read(agent)), StatusCode::FORBIDDEN);
    let unknown = TestRequest::get()
        .uri("/api/v1/formations/2147483647/reviews/")
        .insert_header(("Authorization", jwt_for(agent)));
    assert_eq!(status_of!(app, unknown), StatusCode::FORBIDDEN);

    // Enrolled, not completed: nothing is recorded.
    enrol(ctx.db(), agent, course).await;
    assert_eq!(
        status_of!(app, publish(agent, review.clone())),
        StatusCode::CONFLICT
    );
    let body: Value = test::call_and_read_body_json(&app, read(agent).to_request()).await;
    assert_eq!(body, json!({ "reviews": [] }));

    complete(ctx.db(), agent, course, module).await;
    for invalid in [
        json!({ "rating": 0, "comment": "Avis" }),
        json!({ "rating": 6, "comment": "Avis" }),
        json!({ "rating": 4, "comment": "   " }),
        json!({ "rating": 4, "comment": "" }),
        json!({ "rating": 4, "comment": "x".repeat(5001) }),
        json!({ "rating": 4 }),
        json!({ "comment": "Avis" }),
        json!({ "rating": 4, "comment": "Avis", "extra": true }),
    ] {
        assert_eq!(
            status_of!(app, publish(agent, invalid.clone())),
            StatusCode::BAD_REQUEST,
            "{invalid}"
        );
    }
    let path = TestRequest::post()
        .uri("/api/v1/formations/abc/reviews/")
        .insert_header(("Authorization", jwt_for(agent)))
        .set_json(review.clone());
    assert_eq!(status_of!(app, path), StatusCode::BAD_REQUEST);

    // Published: the review carries its author and the trimmed comment.
    let body: Value = test::call_and_read_body_json(
        &app,
        publish(
            agent,
            json!({ "rating": 4, "comment": "  Formation claire et utile.  " }),
        )
        .to_request(),
    )
    .await;
    assert_eq!(body["id"], json!(agent));
    assert_eq!(body["rating"], 4);
    assert_eq!(body["comment"], "Formation claire et utile.");
    assert!(body["author"].as_str().is_some_and(|name| !name.is_empty()));
    assert!(body["updated_at"]
        .as_str()
        .is_some_and(|date| date.ends_with('Z')));

    // Listed to an enrolled participant, never to someone who is not enrolled.
    let other = create_user(ctx.db()).await;
    enrol(ctx.db(), other, course).await;
    let body: Value = test::call_and_read_body_json(&app, read(other).to_request()).await;
    assert_eq!(body["reviews"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["reviews"][0]["comment"], "Formation claire et utile.");
    assert_eq!(status_of!(app, read(outsider)), StatusCode::FORBIDDEN);

    // Publishing again replaces the caller's review, and counts in the average like a rating.
    let body: Value = test::call_and_read_body_json(
        &app,
        publish(
            agent,
            json!({ "rating": 2, "comment": "Finalement moyen." }),
        )
        .to_request(),
    )
    .await;
    assert_eq!(body["rating"], 2);
    let body: Value = test::call_and_read_body_json(&app, read(agent).to_request()).await;
    assert_eq!(body["reviews"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["reviews"][0]["comment"], "Finalement moyen.");
}
