//! MAIR-1312: the e-learning administration routes stay closed when they are mounted under a prefix
//! `AdminMiddleware` does not recognise as an administration path: every handler takes the lib's
//! `AdminUser` extractor, which only the middleware's grant provides.

use actix_web::http::StatusCode;
use actix_web::test::TestRequest;
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;

use crate::endpoints::{jwt_for, TestContext};
use crate::queries::fixtures::{create_course, create_user};
use crate::{init_app, status_of};

/// The administration scope of the module mounted under `/backoffice`, behind the JWT gate and
/// `AdminMiddleware`, as a mistaken remount would do: the middleware sees no `/api/v<n>/admin`.
macro_rules! init_remounted_app {
    ($ctx:expr) => {{
        let storage: std::sync::Arc<dyn elearning_api::storage::FileStorage> = $ctx.storage.clone();
        actix_web::test::init_service(
            actix_web::App::new().app_data($ctx.state.clone()).service(
                actix_web::web::scope("/backoffice")
                    .app_data(actix_web::web::Data::from(storage))
                    .wrap(mairie360_api_lib::security::JwtMiddleware)
                    .configure(|cfg| elearning_api::endpoints::v1::admin::configure(cfg, None)),
            ),
        )
        .await
    }};
}

#[actix_web::test]
async fn mair_1312_admin_routes_mounted_elsewhere_stay_closed() {
    let ctx = TestContext::new().await;
    let app = init_remounted_app!(ctx);
    let agent_id = create_user(ctx.db()).await;
    let course_id = create_course(ctx.db(), "RGPD", "Comprendre le RGPD").await;
    let admin_id = *ADMIN_ID.get().unwrap();

    let routes = [
        TestRequest::get().uri("/backoffice/admin/elearning/formations/"),
        TestRequest::get().uri(&format!(
            "/backoffice/admin/elearning/formations/{course_id}/"
        )),
        TestRequest::get().uri("/backoffice/admin/elearning/users/"),
        TestRequest::get().uri(&format!("/backoffice/admin/elearning/users/{agent_id}/")),
        TestRequest::get().uri("/backoffice/admin/elearning/stats/"),
        TestRequest::post()
            .uri(&format!(
                "/backoffice/admin/elearning/formations/{course_id}/"
            ))
            .set_json(serde_json::json!({ "user_id": agent_id })),
        TestRequest::delete().uri(&format!(
            "/backoffice/admin/elearning/formations/{course_id}/"
        )),
        TestRequest::post()
            .uri("/backoffice/admin/elearning/uploads/")
            .set_json(serde_json::json!({
                "file_type": "pdf",
                "file_name": "guide.pdf",
                "content_type": "application/pdf",
                "size_bytes": 1024
            })),
    ];
    for (index, route) in routes.into_iter().enumerate() {
        let req = route.insert_header(("Authorization", jwt_for(agent_id)));
        assert_eq!(status_of!(app, req), StatusCode::FORBIDDEN, "route {index}");
    }
    // Without the middleware's grant nobody passes, an administrator included: it fails closed.
    let req = TestRequest::get()
        .uri("/backoffice/admin/elearning/formations/")
        .insert_header(("Authorization", jwt_for(admin_id)));
    assert_eq!(status_of!(app, req), StatusCode::FORBIDDEN);
}

#[actix_web::test]
async fn mair_1312_an_administrator_still_reaches_the_routes_where_they_belong() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let admin_id = *ADMIN_ID.get().unwrap();
    for uri in [
        "/api/v1/admin/elearning/formations/",
        "/api/v1/admin/elearning/users/",
        "/api/v1/admin/elearning/stats/",
    ] {
        let req = TestRequest::get()
            .uri(uri)
            .insert_header(("Authorization", jwt_for(admin_id)));
        assert_eq!(status_of!(app, req), StatusCode::OK, "{uri}");
    }
}
