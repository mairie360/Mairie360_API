//! This API cannot read a password hash (its Postgres role has no grant on `users.password`): the
//! three routes that require the current password ask the authentication API whether it is the
//! right one. A wrong password is refused and an unanswered check is an error; in both cases
//! nothing is written.

use crate::common::fake_resend;
use crate::common::password_check::{password_check, unavailable_password_check};
use crate::common::sessions::CreateSessionQueryView;
use crate::common::{core_db_url, get_raw_pool, own_db_url};
use actix_web::{http::StatusCode, test, web, App};
use base64::{engine::general_purpose, Engine as _};
use core_api::auth_client::PasswordCheck;
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use core_api::second_factor::{code_for_step, now_unix, step_at, SecretCipher};
use core_api::session_jwt::generate_session_jwt;
use data_encoding::BASE32_NOPAD;
use mairie360_api_lib::test_setup::redis_setup::start_redis_container;
use mairie360_api_lib::{password::hash_password, security::JwtMiddleware, state::AppState};
use serde_json::{json, Value};
use serial_test::serial;
use sqlx::PgPool;
use uuid::Uuid;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // Same values as the other endpoint tests: they share the test binary.
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

const PASSWORD: &str = "Correct!Pass123";
const NEW_PASSWORD: &str = "Changed!Pass456";

/// Same wiring as `main.rs`, with `$checker` standing for the authentication API.
macro_rules! init_app {
    ($state:expr, $checker:expr) => {
        test::init_service(
            App::new()
                .app_data($state.clone())
                .app_data($checker)
                .app_data(fake_resend::account_emails())
                .app_data(web::Data::new(
                    SecretCipher::from_base64(&general_purpose::STANDARD.encode([5u8; 32]))
                        .unwrap(),
                ))
                .service(
                    web::scope("/api")
                        .wrap(actix_web::middleware::from_fn(session_guard))
                        .wrap(JwtMiddleware)
                        .configure(config),
                ),
        )
        .await
    };
}

macro_rules! call {
    ($app:expr, $req:expr) => {{
        let resp = test::call_service(&$app, $req.to_request()).await;
        let status = resp.status();
        let body = test::read_body(resp).await;
        (
            status,
            serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null),
        )
    }};
}

/// What the three routes could have written for an account.
#[derive(Debug, PartialEq, Eq)]
struct Account {
    password: String,
    email: String,
    first_name: String,
    open_sessions: i64,
    factor_is_on: bool,
    unused_backup_codes: i64,
}

async fn account(raw: &PgPool, user_id: i32) -> Account {
    let (password, email, first_name): (String, String, String) =
        sqlx::query_as("SELECT password, email, first_name FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(raw)
            .await
            .unwrap();
    let (open_sessions, factor_is_on, unused_backup_codes): (i64, bool, i64) = sqlx::query_as(
        "SELECT \
            (SELECT count(*) FROM sessions WHERE user_id = $1 AND revoked_at IS NULL), \
            EXISTS (SELECT 1 FROM user_totp WHERE user_id = $1 AND confirmed_at IS NOT NULL), \
            (SELECT count(*) FROM user_backup_codes WHERE user_id = $1 AND used_at IS NULL)",
    )
    .bind(user_id)
    .fetch_one(raw)
    .await
    .unwrap();
    Account {
        password,
        email,
        first_name,
        open_sessions,
        factor_is_on,
        unused_backup_codes,
    }
}

/// `Authorization` header of a new session of `user_id`.
async fn bearer(user_id: i32) -> (&'static str, String) {
    let session_id = Uuid::new_v4();
    let user_id = u64::try_from(user_id).unwrap();
    CreateSessionQueryView::with_id(
        session_id,
        user_id,
        &core_api::refresh_token::hash(&Uuid::new_v4().to_string()),
        "any_device",
        std::net::IpAddr::from([0, 0, 0, 0]),
    )
    .open()
    .await
    .unwrap();
    let jwt = generate_session_jwt(user_id, session_id, "").unwrap();
    ("Authorization", format!("Bearer {jwt}"))
}

/// The three requests that require the current password, sent with `password`, and the status
/// each one answers. Everything else in them is valid, so only the password check can refuse.
struct Attempts {
    change_password: StatusCode,
    change_email: StatusCode,
    disable_second_factor: StatusCode,
    /// The address `GET /user/me/` shows as waiting for its confirmation afterwards.
    pending_email: Value,
}

/// Creates an account holding `PASSWORD`, two sessions and an active second factor, sends the
/// three requests with `password` through an application using `checker`, and returns their
/// statuses with the account before and after, and the address the e-mail change asked for.
async fn attempt(
    checker: web::Data<PasswordCheck>,
    password: &str,
) -> (Attempts, Account, Account, String) {
    std::sync::LazyLock::force(&INIT);
    let (_redis, redis) = start_redis_container().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let raw = get_raw_pool(own_db_url().await).await;
    let app = init_app!(state, checker);

    let email = format!("password.check.{}@example.com", Uuid::new_v4());
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users (first_name, last_name, email, password, status, first_connect, \
         is_archived) VALUES ('Alice', 'Test', $1, $2, 'active', FALSE, FALSE) RETURNING id",
    )
    .bind(&email)
    .bind(hash_password(PASSWORD).unwrap())
    .fetch_one(&raw)
    .await
    .unwrap();
    let auth = bearer(id).await;
    // Another session: a password change would close it.
    bearer(id).await;

    // The second factor is enrolled through the routes, which ask for no password.
    let (status, setup) = call!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/2fa/setup/")
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK, "{setup}");
    let secret = BASE32_NOPAD
        .decode(setup["secret"].as_str().unwrap().as_bytes())
        .unwrap();
    let (status, confirmed) = call!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/2fa/confirm/")
            .insert_header(auth.clone())
            .set_json(json!({ "code": code_for_step(&secret, step_at(now_unix())) }))
    );
    assert_eq!(status, StatusCode::OK, "{confirmed}");
    let backup_code = confirmed["backup_codes"][0].as_str().unwrap().to_string();

    let before = account(&raw, id).await;
    assert_eq!(
        (
            before.open_sessions,
            before.factor_is_on,
            before.unused_backup_codes
        ),
        (2, true, 10)
    );

    let new_email = format!("moved.{}@example.com", Uuid::new_v4());
    let (change_email, _) = call!(
        app,
        test::TestRequest::patch()
            .uri("/api/v1/user/me/")
            .insert_header(auth.clone())
            .set_json(json!({
                "first_name": "Alicia",
                "email": new_email,
                "current_password": password
            }))
    );
    let (disable_second_factor, _) = call!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/2fa/disable/")
            .insert_header(auth.clone())
            .set_json(json!({ "password": password, "code": backup_code }))
    );

    // Last: once it is changed, `password` is no longer the current one.
    let (change_password, _) = call!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/password")
            .insert_header(auth.clone())
            .set_json(json!({ "current_password": password, "new_password": NEW_PASSWORD }))
    );

    let (status, me) = call!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/")
            .insert_header(auth)
    );
    assert_eq!(status, StatusCode::OK, "{me}");

    let after = account(&raw, id).await;
    (
        Attempts {
            change_password,
            change_email,
            disable_second_factor,
            pending_email: me["pending_email"].clone(),
        },
        before,
        after,
        new_email,
    )
}

#[tokio::test]
#[serial(process_env, fake_resend)]
async fn mair_1239_a_wrong_current_password_is_refused_and_nothing_is_written() {
    let (attempts, before, after, new_email) =
        attempt(password_check().await, "Wrong!Pass123").await;

    assert_eq!(attempts.change_password, StatusCode::FORBIDDEN);
    assert_eq!(attempts.change_email, StatusCode::FORBIDDEN);
    assert_eq!(attempts.disable_second_factor, StatusCode::BAD_REQUEST);
    assert!(attempts.pending_email.is_null());
    assert_eq!(after, before);
    assert!(fake_resend::sent_to(&new_email).is_empty());
}

#[tokio::test]
#[serial(process_env, fake_resend)]
async fn mair_1239_an_unanswered_password_check_is_an_error_and_nothing_is_written() {
    // The right password: only the authentication API could tell, and it does not answer.
    let (attempts, before, after, new_email) =
        attempt(unavailable_password_check(), PASSWORD).await;

    assert_eq!(attempts.change_password, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(attempts.change_email, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        attempts.disable_second_factor,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(attempts.pending_email.is_null());
    assert_eq!(after, before);
    assert!(fake_resend::sent_to(&new_email).is_empty());
}

/// Control of the two tests above: with the right password and an authentication API that
/// answers, the same three requests are accepted, so the refusals come from the check alone.
#[tokio::test]
#[serial(process_env, fake_resend)]
async fn mair_1239_the_right_current_password_is_accepted() {
    let (attempts, before, after, new_email) = attempt(password_check().await, PASSWORD).await;

    assert_eq!(attempts.change_password, StatusCode::NO_CONTENT);
    assert_eq!(attempts.change_email, StatusCode::OK);
    assert_eq!(attempts.disable_second_factor, StatusCode::NO_CONTENT);
    assert_eq!(attempts.pending_email, json!(new_email));
    assert_ne!(after.password, before.password);
    assert_eq!(after.first_name, "Alicia");
    assert_eq!(after.open_sessions, 1, "the other session is closed");
    assert!(!after.factor_is_on);
    assert_eq!(fake_resend::sent_to(&new_email).len(), 1);
}
