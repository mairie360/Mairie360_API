use crate::common::core_db_url;
use crate::common::get_raw_pool;
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use mairie360_api_lib::{
    jwt_manager::generate_jwt, password::is_hashed, security::JwtMiddleware, state::AppState,
    test_setup::queries_setup::ADMIN_ID,
};
use serde_json::json;
use sqlx::Row;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

/// Même montage que `main.rs` : routes publiques puis scope `/api` protégé par `JwtMiddleware`
/// (qui laisse passer tout ce qui est sous `/auth`).
macro_rules! init_app {
    ($state:expr) => {
        test::init_service(
            App::new()
                .app_data($state.clone())
                .service(web::scope("/api").wrap(JwtMiddleware).configure(config)),
        )
        .await
    };
}

async fn fetch_stored_password(pool: &sqlx::PgPool, email: &str) -> String {
    sqlx::query("SELECT password FROM users WHERE email = $1")
        .bind(email)
        .fetch_one(pool)
        .await
        .unwrap()
        .get("password")
}

/// `Authorization` header of an administrator (`/admin` is guarded by `admin_guard`).
fn admin_auth_header() -> (&'static str, String) {
    let admin_id = *ADMIN_ID.get().unwrap();
    let token = generate_jwt(&admin_id.to_string(), "user").unwrap();
    ("Authorization", format!("Bearer {token}"))
}

#[tokio::test]
async fn admin_user_creation_stores_a_hash_not_the_plaintext_password() {
    std::sync::LazyLock::force(&INIT);
    let host = crate::common::own_db_url().await;
    let state =
        web::Data::new(AppState::new(crate::common::redis_url().await, core_db_url().await).await);
    let app = init_app!(state);
    let raw_pool = get_raw_pool(host.clone()).await;

    let email = format!("hash_register_{}@example.com", uuid::Uuid::new_v4());
    let req = test::TestRequest::post()
        .uri("/api/v1/admin/users/")
        .insert_header(admin_auth_header())
        .set_json(json!({
            "first_name": "Hash",
            "last_name": "Test",
            "email": email,
            "password": "plaintext_password_123",
        }))
        .to_request();
    let resp = test::call_service(&app, req).await;
    assert_eq!(resp.status(), StatusCode::CREATED);

    let stored_password = fetch_stored_password(&raw_pool, &email).await;
    assert_ne!(stored_password, "plaintext_password_123");
    assert!(is_hashed(&stored_password));
}
