//! Authorization and authentication fixes of the 2026-10-02 audit (MAIR-390).

use crate::common::core_db_url;
use crate::common::fake_resend;
use crate::common::get_raw_pool;
use crate::common::password_check::password_check;
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use core_api::rate_limit::RateLimits;
use mairie360_api_lib::test_setup::redis_setup::start_redis_container;
use mairie360_api_lib::{
    jwt_manager::generate_jwt, password::hash_password, security::JwtMiddleware, state::AppState,
};
use serde_json::{json, Value};
use serial_test::serial;
use sqlx::{PgPool, Row};

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

const PASSWORD: &str = "Correct!Pass123";

/// Same wiring as `main.rs`, optionally with the rate limits.
macro_rules! init_app {
    ($state:expr) => {
        init_app!($state, App::new())
    };
    ($state:expr, $app:expr) => {
        test::init_service(
            $app.app_data($state.clone()).service(
                web::scope("/api")
                    .wrap(actix_web::middleware::from_fn(session_guard))
                    .wrap(JwtMiddleware)
                    .configure(config),
            ),
        )
        .await
    };
}

async fn setup() -> (web::Data<AppState>, PgPool) {
    std::sync::LazyLock::force(&INIT);
    let host = crate::common::own_db_url().await;
    let state =
        web::Data::new(AppState::new(crate::common::redis_url().await, core_db_url().await).await);
    (state, get_raw_pool(host.clone()).await)
}

/// Inserts an account with `PASSWORD` and returns `(id, email)`.
async fn create_account(raw: &PgPool, first_connect: bool, archived: bool) -> (i32, String) {
    let email = format!("hardening.{}@example.com", uuid::Uuid::new_v4());
    let id: i32 = sqlx::query(
        "INSERT INTO users (first_name, last_name, email, password, phone_number, status, \
         first_connect, is_archived) \
         VALUES ('Audit', 'Test', $1, $2, '0612345678', 'active', $3, $4) RETURNING id",
    )
    .bind(&email)
    .bind(hash_password(PASSWORD).unwrap())
    .bind(first_connect)
    .bind(archived)
    .fetch_one(raw)
    .await
    .unwrap()
    .get("id");
    (id, email)
}

fn bearer(user_id: i32) -> (&'static str, String) {
    let token = generate_jwt(&user_id.to_string(), "user").unwrap();
    ("Authorization", format!("Bearer {token}"))
}

#[tokio::test]
#[serial(process_env)]
async fn encoded_admin_path_is_still_guarded() {
    let (state, raw) = setup().await;
    let app = init_app!(state);
    let (user_id, _) = create_account(&raw, false, false).await;

    for uri in ["/api/v1/admin/users/", "/api/v1/%61dmin/users/"] {
        let req = test::TestRequest::get()
            .uri(uri)
            .insert_header(bearer(user_id))
            .to_request();
        let status = match test::try_call_service(&app, req).await {
            Ok(resp) => resp.status(),
            Err(error) => error.as_response_error().status_code(),
        };
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
}

#[tokio::test]
#[serial(process_env)]
async fn group_membership_is_added_to_the_group_of_the_path() {
    let (state, raw) = setup().await;
    let app = init_app!(state);
    let (owner, _) = create_account(&raw, false, false).await;
    let (other_owner, _) = create_account(&raw, false, false).await;
    let new_group = |owner: i32| {
        let raw = raw.clone();
        async move {
            sqlx::query(
                "INSERT INTO groups (owner_id, name, description) VALUES ($1, $2, 'test') \
                 RETURNING id",
            )
            .bind(owner)
            .bind(format!("hardening-{}", uuid::Uuid::new_v4()))
            .fetch_one(&raw)
            .await
            .unwrap()
            .get::<i32, _>("id")
        }
    };
    let own_group = new_group(owner).await;
    let foreign_group = new_group(other_owner).await;

    // The body cannot redirect the insertion to a group the caller has no right on.
    let req = test::TestRequest::post()
        .uri(&format!("/api/v1/groups/{own_group}/users/"))
        .insert_header(bearer(owner))
        .set_json(json!({ "user_id": owner, "group_id": foreign_group }))
        .to_request();
    let resp = test::call_service(&app, req).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let member: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM group_members WHERE group_id = $1 AND user_id = $2)",
    )
    .bind(foreign_group)
    .bind(owner)
    .fetch_one(&raw)
    .await
    .unwrap();
    assert!(!member);

    // Not a member and no `read` right: the foreign group is not readable.
    for uri in [
        format!("/api/v1/groups/{foreign_group}/"),
        format!("/api/v1/groups/{foreign_group}/users/"),
    ] {
        let req = test::TestRequest::get()
            .uri(&uri)
            .insert_header(bearer(owner))
            .to_request();
        let resp = test::call_service(&app, req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{uri}");
    }
    let req = test::TestRequest::get()
        .uri(&format!("/api/v1/groups/{own_group}/users/"))
        .insert_header(bearer(owner))
        .to_request();
    assert_eq!(test::call_service(&app, req).await.status(), StatusCode::OK);
}

#[tokio::test]
#[serial(process_env)]
async fn other_users_record_shows_phone_and_hides_archived_accounts() {
    let (state, raw) = setup().await;
    let app = init_app!(state);
    let (reader, _) = create_account(&raw, false, false).await;
    let (target, _) = create_account(&raw, false, false).await;
    let (archived, _) = create_account(&raw, false, true).await;

    let get = |id: i32, as_user: i32| {
        test::TestRequest::get()
            .uri(&format!("/api/v1/user/{id}/"))
            .insert_header(bearer(as_user))
    };
    // MAIR-288: the phone is visible to every agent (decision of the mairie, professional use).
    // Inserted the legacy way (French national number, no country), read back in E.164.
    for as_user in [reader, target] {
        let body: Value =
            test::read_body_json(test::call_service(&app, get(target, as_user).to_request()).await)
                .await;
        assert_eq!(body["phone"], "+33612345678");
        assert_eq!(body["phone_country"], "FR");
    }
    // An archived account stays hidden from the other agents (MAIR-390, MAIR-288).
    let resp = test::call_service(&app, get(archived, reader).to_request()).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
#[serial(process_env, fake_resend)]
async fn email_change_requires_the_current_password() {
    let (_, raw) = setup().await;
    let (_redis, redis_config) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis_config.url.clone(), core_db_url().await).await);
    let app = init_app!(
        state,
        App::new()
            .app_data(fake_resend::account_emails())
            .app_data(password_check().await)
    );
    let (user_id, email) = create_account(&raw, false, false).await;
    let new_email = format!("moved.{}@example.com", uuid::Uuid::new_v4());

    let patch = |body: Value| {
        test::TestRequest::patch()
            .uri("/api/v1/user/me/")
            .insert_header(bearer(user_id))
            .set_json(body)
    };
    let resp = test::call_service(&app, patch(json!({ "email": new_email })).to_request()).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let resp = test::call_service(
        &app,
        patch(json!({ "email": new_email, "current_password": "Wrong!Pass123" })).to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = test::call_service(
        &app,
        patch(json!({ "email": new_email, "current_password": PASSWORD })).to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    // MAIR-696: the address is only requested, the account keeps its own until it is confirmed.
    let stored: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(stored, email);
}

/// MAIR-746: a session holder (stolen cookie, workstation left open) could guess the current
/// password through the e-mail change without any limit. 5 checks per user per 15 minutes, right
/// or wrong, then 429 with Retry-After; other users and changes without e-mail are not affected.
#[tokio::test]
#[serial(process_env, fake_resend)]
async fn mair_746_current_password_checks_are_rate_limited_per_user() {
    let (_, raw) = setup().await;
    let (_redis, redis_config) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis_config.url.clone(), core_db_url().await).await);
    let limits = web::Data::new(RateLimits::default());
    let app = init_app!(
        state,
        App::new()
            .app_data(limits)
            .app_data(fake_resend::account_emails())
            .app_data(password_check().await)
    );
    let (user_id, email) = create_account(&raw, false, false).await;
    let (other_id, _) = create_account(&raw, false, false).await;
    let new_email = format!("moved.{}@example.com", uuid::Uuid::new_v4());

    let patch = |as_user: i32, body: Value| {
        test::TestRequest::patch()
            .uri("/api/v1/user/me/")
            .insert_header(bearer(as_user))
            .set_json(body)
    };
    let wrong = json!({ "email": new_email, "current_password": "Wrong!Pass123" });
    for attempt in 0..5 {
        let resp = test::call_service(&app, patch(user_id, wrong.clone()).to_request()).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "attempt {attempt}");
    }
    // The budget is spent: even the right password is refused, before being checked.
    let right = json!({ "email": new_email, "current_password": PASSWORD });
    let resp = test::call_service(&app, patch(user_id, right.clone()).to_request()).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp.headers().contains_key("retry-after"));
    let body = test::read_body(resp).await;
    assert_eq!(body, "Too many requests, please try again later.");

    // Nothing changed, and a change without e-mail checks no password: not limited.
    let stored: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&raw)
        .await
        .unwrap();
    assert_eq!(stored, email);
    let resp = test::call_service(
        &app,
        patch(user_id, json!({ "first_name": "Jeanne" })).to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // The budget is per user: another account still changes its e-mail.
    let other_email = format!("moved.{}@example.com", uuid::Uuid::new_v4());
    let resp = test::call_service(
        &app,
        patch(
            other_id,
            json!({ "email": other_email, "current_password": PASSWORD }),
        )
        .to_request(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
}
