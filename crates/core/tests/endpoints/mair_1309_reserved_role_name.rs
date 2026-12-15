//! MAIR-1309: the role name `service` named the identity of the services calling one another. No
//! role may take it, on creation, replacement or rename, whatever its case.

use crate::common::{core_db_url, get_raw_pool, users::unique_marker};
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};
use serde_json::json;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

macro_rules! init_app {
    ($state:expr) => {
        test::init_service(
            App::new().app_data($state.clone()).service(
                web::scope("/api")
                    .wrap(actix_web::middleware::from_fn(session_guard))
                    .wrap(JwtMiddleware)
                    .configure(config),
            ),
        )
        .await
    };
}

fn admin_bearer() -> (&'static str, String) {
    let token = generate_jwt(&ADMIN_ID.get().unwrap().to_string(), "admin").unwrap();
    ("Authorization", format!("Bearer {token}"))
}

#[tokio::test]
async fn mair_1309_no_role_can_be_named_service() {
    std::sync::LazyLock::force(&INIT);
    let state = web::Data::new(AppState::new(String::new(), core_db_url().await).await);
    let app = init_app!(state);
    let raw = get_raw_pool(crate::common::own_db_url().await).await;

    for name in ["service", "Service", " SERVICE "] {
        let create = test::TestRequest::post()
            .uri("/api/v1/admin/roles/")
            .insert_header(admin_bearer())
            .set_json(json!({ "name": name, "description": "Pass for a service" }));
        let answer = test::call_service(&app, create.to_request()).await;
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "create {name:?}");
        let body = test::read_body(answer).await;
        assert_eq!(body, "Invalid `name`: this name is reserved");
    }

    let name = format!("Role {}", unique_marker("reserved"));
    let create = test::TestRequest::post()
        .uri("/api/v1/admin/roles/")
        .insert_header(admin_bearer())
        .set_json(json!({ "name": name, "description": "Agent" }));
    assert_eq!(
        test::call_service(&app, create.to_request()).await.status(),
        StatusCode::OK
    );
    let id: i32 = sqlx::query_scalar("SELECT id FROM roles WHERE name = $1")
        .bind(&name)
        .fetch_one(&raw)
        .await
        .unwrap();

    let rename = test::TestRequest::patch()
        .uri(&format!("/api/v1/admin/roles/{id}"))
        .insert_header(admin_bearer())
        .set_json(json!({ "name": "Service" }));
    assert_eq!(
        test::call_service(&app, rename.to_request()).await.status(),
        StatusCode::BAD_REQUEST
    );
    let replace = test::TestRequest::put()
        .uri(&format!("/api/v1/admin/roles/{id}"))
        .insert_header(admin_bearer())
        .set_json(json!({ "name": "service", "description": "Agent", "can_be_deleted": true }));
    assert_eq!(
        test::call_service(&app, replace.to_request())
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    let still: String = sqlx::query_scalar("SELECT name FROM roles WHERE id = $1")
        .bind(id)
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(still, name, "the role keeps its name");
    let services: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM roles WHERE lower(btrim(name)) = 'service'")
            .fetch_one(&raw)
            .await
            .unwrap();
    assert_eq!(services, 0, "no role is named service");
}
