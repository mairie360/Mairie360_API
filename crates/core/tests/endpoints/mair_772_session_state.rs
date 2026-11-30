//! MAIR-772: the state of a session is cached in Redis (`session:<sid>`) and every revocation writes
//! the revoked state there, so the APIs accept the current token without a database query and
//! refuse the token of a closed session.

use crate::common::core_db_url;
use crate::common::sessions::CreateSessionQueryView;
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use core_api::session_jwt::generate_session_jwt;
use mairie360_api_lib::jwt_manager::{read_session_state, SessionStatus};
use mairie360_api_lib::test_setup::redis_setup::start_redis_container;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};
use uuid::Uuid;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // Same values as the other endpoint tests: they share the test binary.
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

/// Opens a session for user 1 as the sign-in does and returns its id.
async fn open_session() -> Uuid {
    let session_id = Uuid::new_v4();
    let refresh_token = format!("mair772_{}", Uuid::new_v4());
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
    session_id
}

#[tokio::test]
async fn mair_772_logout_writes_the_revoked_state() {
    std::sync::LazyLock::force(&INIT);
    let (_redis, redis) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let app = init_app!(state);

    let sid = open_session().await;
    let jwt = generate_session_jwt(1, sid, "").unwrap();
    assert_eq!(
        status!(app, get_sessions(&jwt).to_request()),
        StatusCode::OK
    );

    let logout = test::TestRequest::post()
        .uri("/api/v1/sessions/logout")
        .insert_header(("Authorization", format!("Bearer {jwt}")))
        .to_request();
    assert_eq!(status!(app, logout), StatusCode::NO_CONTENT);

    let revoked = read_session_state(state.get_redis(), &sid.to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revoked.state, SessionStatus::Revoked);
    assert_eq!(
        status!(app, get_sessions(&jwt).to_request()),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn mair_772_a_session_revoked_in_the_database_only_is_refused() {
    std::sync::LazyLock::force(&INIT);
    let (_redis, redis) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let app = init_app!(state);

    let sid = open_session().await;
    let jwt = generate_session_jwt(1, sid, "").unwrap();
    // Revoked by another writer (raw SQL): nothing in Redis, the database decides.
    let pool = crate::common::get_raw_pool(crate::common::own_db_url().await).await;
    sqlx::query("UPDATE sessions SET revoked_at = now() WHERE id = $1")
        .bind(sid)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        status!(app, get_sessions(&jwt).to_request()),
        StatusCode::UNAUTHORIZED
    );
    assert!(read_session_state(state.get_redis(), &sid.to_string())
        .await
        .unwrap()
        .is_none());
}
