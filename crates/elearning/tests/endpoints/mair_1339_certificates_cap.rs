//! MAIR-1339: the yearly export holds at most 200 attestations (`413` beyond), and both
//! attestation routes render their PDF on the blocking pool.

use actix_web::http::StatusCode;
use actix_web::test::{self, TestRequest};
use elearning_api::endpoints::v1::formations::certificates::endpoint::MAX_CERTIFICATES_PER_EXPORT;

use crate::endpoints::{jwt_for, TestContext};
use crate::init_app;
use crate::queries::fixtures::{complete_many, create_user};

fn yearly(agent: i32) -> TestRequest {
    TestRequest::get()
        .uri("/api/v1/formations/certificates/")
        .insert_header(("Authorization", jwt_for(agent)))
}

#[actix_web::test]
async fn mair_1339_an_export_at_the_cap_holds_one_page_per_formation() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let agent = create_user(ctx.db()).await;
    let cap = i32::try_from(MAX_CERTIFICATES_PER_EXPORT).unwrap();
    complete_many(ctx.db(), agent, cap, "Formation au plafond").await;

    let response = test::call_service(&app, yearly(agent).to_request()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let pdf = test::read_body(response).await;
    assert!(pdf.starts_with(b"%PDF-"));
    assert!(String::from_utf8_lossy(&pdf).contains(&format!("/Count {cap}")));
}

#[actix_web::test]
async fn mair_1339_an_export_over_the_cap_is_refused_with_413() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let agent = create_user(ctx.db()).await;
    let over = i32::try_from(MAX_CERTIFICATES_PER_EXPORT).unwrap() + 1;
    complete_many(ctx.db(), agent, over, "Formation au-delà").await;

    let response = test::call_service(&app, yearly(agent).to_request()).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = test::read_body(response).await;
    assert_eq!(
        String::from_utf8_lossy(&body),
        "More than 200 formations completed this year: download their attestations one by one."
    );
}

#[test]
fn mair_1339_both_routes_render_on_the_blocking_pool() {
    for source in [
        include_str!("../../src/endpoints/v1/formations/certificates/endpoint.rs"),
        include_str!("../../src/endpoints/v1/formations/formation_id/certificate/endpoint.rs"),
    ] {
        assert!(source.contains("web::block(move || render("), "{source}");
    }
}
