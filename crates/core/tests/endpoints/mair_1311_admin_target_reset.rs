//! MAIR-1311: one administrator token no longer takes over the account of another administrator.
//! The password and second-factor resets refuse a target holding the Admin role, suspended or not,
//! and the password reset of an agent writes an audit row naming the administrator and the reason.

use crate::common::{core_db_url_for, get_pool_for, get_raw_pool, users::create_user};
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::test_setup::isolated::isolated_db;
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};
use serde_json::json;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

const ADMIN_TARGET: &str = "The account of an administrator cannot be reset by an administrator.";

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

fn reset_password(id: i32) -> test::TestRequest {
    test::TestRequest::patch()
        .uri(&format!("/api/v1/admin/users/{id}/password"))
        .insert_header(admin_bearer())
        .set_json(json!({ "new_password": "UnBonMotDePasse!123" }))
}

fn reset_two_factor(id: i32) -> test::TestRequest {
    test::TestRequest::delete()
        .uri(&format!("/api/v1/admin/users/{id}/2fa"))
        .insert_header(admin_bearer())
}

#[tokio::test]
async fn mair_1311_an_administrator_cannot_reset_another_administrator() {
    std::sync::LazyLock::force(&INIT);
    // Its own database: it adds administrators.
    let db = isolated_db().await;
    let state = web::Data::new(AppState::new(String::new(), core_db_url_for(&db)).await);
    let app = init_app!(state);
    let pool = get_pool_for(&db).await;
    let raw = get_raw_pool(db.url()).await;

    let other_admin = create_user(&pool, "Admin", "mair1311a").await;
    let suspended_admin = create_user(&pool, "Suspended", "mair1311s").await;
    for id in [other_admin, suspended_admin] {
        sqlx::query(
            "INSERT INTO user_roles (user_id, role_id) SELECT $1, id FROM roles WHERE name = 'Admin'",
        )
        .bind(id)
        .execute(&raw)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE users SET status = 'suspended' WHERE id = $1")
        .bind(suspended_admin)
        .execute(&raw)
        .await
        .unwrap();
    let before: Option<String> = sqlx::query_scalar("SELECT password FROM users WHERE id = $1")
        .bind(other_admin)
        .fetch_one(&raw)
        .await
        .unwrap();

    for id in [other_admin, suspended_admin] {
        for request in [reset_password(id), reset_two_factor(id)] {
            let answer = test::call_service(&app, request.to_request()).await;
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "user {id}");
            assert_eq!(test::read_body(answer).await, ADMIN_TARGET);
        }
    }
    let after: Option<String> = sqlx::query_scalar("SELECT password FROM users WHERE id = $1")
        .bind(other_admin)
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(
        before, after,
        "the password of the administrator is unchanged"
    );
}

#[tokio::test]
async fn mair_1311_the_password_reset_of_an_agent_is_audited() {
    std::sync::LazyLock::force(&INIT);
    let db = isolated_db().await;
    let state = web::Data::new(AppState::new(String::new(), core_db_url_for(&db)).await);
    let app = init_app!(state);
    let pool = get_pool_for(&db).await;
    let raw = get_raw_pool(db.url()).await;
    let agent = create_user(&pool, "Agent", "mair1311g").await;

    assert_eq!(
        test::call_service(&app, reset_password(agent).to_request())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        test::call_service(&app, reset_two_factor(agent).to_request())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );

    let (action_by, reason): (Option<i32>, Option<String>) = sqlx::query_as(
        "SELECT action_by, reason FROM users_audit_log \
         WHERE user_id = $1 AND action_type = 'UPDATE' ORDER BY audit_id DESC LIMIT 1",
    )
    .bind(agent)
    .fetch_one(&raw)
    .await
    .unwrap();
    let admin = *ADMIN_ID.get().unwrap();
    assert_eq!(action_by, Some(admin));
    assert_eq!(reason.as_deref(), Some("admin_password_reset"));
}
