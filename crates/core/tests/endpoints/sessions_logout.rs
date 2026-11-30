//! MAIR-226: `POST /api/v1/sessions/logout` revokes the JWT's session from the JWT alone.

use crate::common::sessions::CreateSessionQueryView;
use crate::common::{core_db_url, get_raw_pool, own_db_url};
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use core_api::session_jwt::generate_session_jwt;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::test_setup::redis_setup::start_redis_container;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};
use serde_json::json;
use uuid::Uuid;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // Same values as the other endpoint tests: they share the test binary.
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

/// Same wiring as `main.rs`.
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

macro_rules! status {
    ($app:expr, $req:expr) => {
        match test::try_call_service(&$app, $req).await {
            Ok(resp) => resp.status(),
            Err(err) => err.as_response_error().status_code(),
        }
    };
}

fn get_sessions(jwt: &str) -> test::TestRequest {
    test::TestRequest::get()
        .uri("/api/v1/sessions/")
        .insert_header(("Authorization", format!("Bearer {jwt}")))
}

fn logout(jwt: &str) -> test::TestRequest {
    test::TestRequest::post()
        .uri("/api/v1/sessions/logout")
        .insert_header(("Authorization", format!("Bearer {jwt}")))
}

/// Opens a session for user 1 as the sign-in does and returns (JWT, refresh token).
async fn open_session() -> (String, String) {
    let session_id = Uuid::new_v4();
    let refresh_token = format!("logout_{}", Uuid::new_v4());
    CreateSessionQueryView::with_id(
        session_id,
        1,
        &core_api::refresh_token::hash(&refresh_token),
        "any_device",
        std::net::IpAddr::from([0, 0, 0, 0]),
    )
    .open()
    .await
    .unwrap();
    (
        generate_session_jwt(1, session_id, "").unwrap(),
        refresh_token,
    )
}

#[tokio::test]
async fn logout_revokes_the_jwt_and_its_refresh_token() {
    std::sync::LazyLock::force(&INIT);
    // Logout writes the revoked session to Redis (MAIR-264).
    let (_redis, redis) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let app = init_app!(state);

    let (jwt, refresh_token) = open_session().await;
    assert_eq!(
        status!(app, get_sessions(&jwt).to_request()),
        StatusCode::OK
    );

    assert_eq!(
        status!(app, logout(&jwt).to_request()),
        StatusCode::NO_CONTENT
    );

    // The same JWT is refused...
    assert_eq!(
        status!(app, get_sessions(&jwt).to_request()),
        StatusCode::UNAUTHORIZED
    );
    // ...and its session is closed in the database, so its refresh token renews nothing.
    let revoked: bool =
        sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM sessions WHERE token_hash = $1")
            .bind(core_api::refresh_token::hash(&refresh_token))
            .fetch_one(&get_raw_pool(own_db_url().await).await)
            .await
            .unwrap();
    assert!(revoked);

    // Logging out again is refused like any other call: the JWT is revoked.
    assert_eq!(
        status!(app, logout(&jwt).to_request()),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn logout_keeps_the_other_sessions() {
    std::sync::LazyLock::force(&INIT);
    // Logout writes the revoked session to Redis (MAIR-264).
    let (_redis, redis) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let app = init_app!(state);

    let (laptop, _) = open_session().await;
    let (phone, _) = open_session().await;

    assert_eq!(
        status!(app, logout(&laptop).to_request()),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        status!(app, get_sessions(&laptop).to_request()),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        status!(app, get_sessions(&phone).to_request()),
        StatusCode::OK
    );
}

#[tokio::test]
async fn legacy_jwt_without_session_id_still_works() {
    std::sync::LazyLock::force(&INIT);
    // Logout writes the revoked session to Redis (MAIR-264).
    let (_redis, redis) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let app = init_app!(state);

    let legacy = generate_jwt("1", "").unwrap();
    assert_eq!(
        status!(app, logout(&legacy).to_request()),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        status!(app, get_sessions(&legacy).to_request()),
        StatusCode::OK
    );
}

#[tokio::test]
async fn logout_requires_a_jwt() {
    std::sync::LazyLock::force(&INIT);
    // Logout writes the revoked session to Redis (MAIR-264).
    let (_redis, redis) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let app = init_app!(state);

    let req = test::TestRequest::post()
        .uri("/api/v1/sessions/logout")
        .to_request();
    assert_eq!(status!(app, req), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_other_session_routes_still_require_jwt() {
    std::sync::LazyLock::force(&INIT);
    let state =
        web::Data::new(AppState::new(crate::common::redis_url().await, core_db_url().await).await);
    let app = init_app!(state);

    let req = test::TestRequest::post()
        .uri("/api/v1/sessions/revoke")
        .set_json(json!({ "refresh_token": "any" }))
        .to_request();
    assert_eq!(status!(app, req), StatusCode::UNAUTHORIZED);
}
