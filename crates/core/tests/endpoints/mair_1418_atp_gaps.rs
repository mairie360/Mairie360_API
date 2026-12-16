//! MAIR-1418 (ATP acceptance on dev): a deleted account leaves the administration list, and a
//! new password that was used recently is refused with `409 password_reused: …`, also when two
//! changes of one account run at once (MAIR-1475).

use crate::common::password_check::{
    always_reused_password_check, password_check, rendezvous_password_check,
    reuse_unavailable_password_check,
};
use crate::common::sessions::CreateSessionQueryView;
use crate::common::users::{create_user, unique_marker};
use crate::common::{core_db_url, get_pool, get_raw_pool, own_db_url};
use actix_web::{http::StatusCode, test, web, App};
use core_api::auth_client::PasswordCheck;
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use core_api::endpoints::v1::user::me::password::endpoint::PASSWORD_REUSED;
use core_api::session_jwt::generate_session_jwt;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::{password::hash_password, security::JwtMiddleware, state::AppState};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // Same values as the other endpoint tests: they share the test binary.
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

const ADMIN_USERS: &str = "/api/v1/admin/users/";
const PASSWORD: &str = "Correct!Pass123";
const NEW_PASSWORD: &str = "Changed!Pass456";

/// Same mounting as `main.rs`, `$checker` standing for the authentication API.
macro_rules! init_app {
    ($state:expr, $checker:expr) => {
        test::init_service(
            App::new()
                .app_data($state.clone())
                .app_data($checker)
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

macro_rules! send {
    ($app:expr, $req:expr) => {{
        let resp = test::call_service(&$app, $req.to_request()).await;
        let status = resp.status();
        let body = test::read_body(resp).await;
        (status, String::from_utf8_lossy(&body).to_string())
    }};
}

fn admin() -> (&'static str, String) {
    (
        "Authorization",
        format!("Bearer {}", generate_jwt("1", "admin").unwrap()),
    )
}

async fn state() -> web::Data<AppState> {
    std::sync::LazyLock::force(&INIT);
    web::Data::new(AppState::new(String::new(), core_db_url().await).await)
}

/// Ids of the administration list for `query`, and its `total`.
macro_rules! listed {
    ($app:expr, $query:expr) => {{
        let resp = test::call_service(
            &$app,
            test::TestRequest::get()
                .uri(&format!("{ADMIN_USERS}?{}", $query))
                .insert_header(admin())
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = test::read_body_json(resp).await;
        let ids: Vec<i64> = body["users"]
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["id"].as_i64().unwrap())
            .collect();
        (ids, body["total"].as_i64().unwrap())
    }};
}

#[tokio::test]
async fn mair_1418_a_deleted_account_leaves_the_administration_list() {
    let state = state().await;
    let app = init_app!(state, password_check().await);
    let pool = get_pool().await;
    let marker = unique_marker("Deleted");
    let kept = i64::from(create_user(&pool, "Kept", &marker).await);
    let deleted = i64::from(create_user(&pool, "Gone", &marker).await);
    let search = format!("search={marker}");

    assert_eq!(listed!(app, &search), (vec![deleted, kept], 2));

    let (status, body) = send!(
        app,
        test::TestRequest::delete()
            .uri(&format!("{ADMIN_USERS}{deleted}/"))
            .insert_header(admin())
    );
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    // Gone from the list and its count, with or without a search; the other account stays.
    assert_eq!(listed!(app, &search), (vec![kept], 1));
    let (all, _) = listed!(app, "page_size=500");
    assert!(all.contains(&kept));
    assert!(!all.contains(&deleted));
    for status in ["active", "invited", "suspended"] {
        let (ids, _) = listed!(app, format!("{search}&account_status={status}"));
        assert!(!ids.contains(&deleted), "{status}");
    }
    // Only an explicit request for the archived accounts lists it.
    assert_eq!(
        listed!(app, format!("{search}&account_status=inactive")),
        (vec![deleted], 1)
    );
}

/// A fresh active account holding `PASSWORD`, and the `Authorization` header of a session of it.
async fn signed_in(raw: &PgPool) -> (i32, (&'static str, String)) {
    let email = format!("reuse.{}@example.com", Uuid::new_v4());
    let id: i32 = sqlx::query(
        "INSERT INTO users (first_name, last_name, email, password, status, first_connect, \
         is_archived) VALUES ('Alice', 'Test', $1, $2, 'active', FALSE, FALSE) RETURNING id",
    )
    .bind(&email)
    .bind(hash_password(PASSWORD).unwrap())
    .fetch_one(raw)
    .await
    .unwrap()
    .get("id");
    let user_id = u64::try_from(id).unwrap();
    let session_id = Uuid::new_v4();
    CreateSessionQueryView::with_id(
        session_id,
        user_id,
        &core_api::refresh_token::hash(&Uuid::new_v4().to_string()),
        "Firefox on Linux",
        std::net::IpAddr::from([203, 0, 113, 7]),
    )
    .open()
    .await
    .unwrap();
    let jwt = generate_session_jwt(user_id, session_id, "").unwrap();
    (id, ("Authorization", format!("Bearer {jwt}")))
}

async fn stored_hash(raw: &PgPool, id: i32) -> String {
    sqlx::query_scalar("SELECT password FROM users WHERE id = $1")
        .bind(id)
        .fetch_one(raw)
        .await
        .unwrap()
}

/// Sends `POST /user/me/password` from a new account through an app asking `checker`, and
/// returns the answer and whether the stored hash changed.
async fn change_password(
    checker: web::Data<PasswordCheck>,
    new_password: &str,
) -> (StatusCode, String, bool) {
    let state = state().await;
    let raw = get_raw_pool(own_db_url().await).await;
    let app = init_app!(state, checker);
    let (id, auth) = signed_in(&raw).await;
    let before = stored_hash(&raw, id).await;
    let (status, body) = send!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/password")
            .insert_header(auth)
            .set_json(json!({ "current_password": PASSWORD, "new_password": new_password }))
    );
    let changed = stored_hash(&raw, id).await != before;
    (status, body, changed)
}

#[tokio::test]
async fn mair_1418_the_current_password_as_new_password_is_a_reused_password() {
    let (status, body, changed) = change_password(password_check().await, PASSWORD).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        "password_reused: this password was used recently, choose a new one."
    );
    assert_eq!(body, PASSWORD_REUSED);
    assert!(!changed);
}

#[tokio::test]
async fn mair_1418_a_password_of_the_history_is_refused_with_409() {
    let (status, body, changed) =
        change_password(always_reused_password_check().await, NEW_PASSWORD).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body, PASSWORD_REUSED);
    assert!(!changed);
}

#[tokio::test]
async fn mair_1418_an_unanswered_history_check_never_lets_the_change_through() {
    let (status, body, changed) =
        change_password(reuse_unavailable_password_check().await, NEW_PASSWORD).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(!changed);
}

#[tokio::test]
async fn mair_1418_a_new_password_is_accepted() {
    let (status, body, changed) = change_password(password_check().await, NEW_PASSWORD).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(changed);
}

/// Sends two `POST /user/me/password` of one account at once (MAIR-1475), with
/// `new_passwords`, through a checker that holds each reuse check until both changes passed
/// their checks. Returns both answers, the final hash and the size of the account's history.
async fn change_password_twice_at_once(
    new_passwords: [&'static str; 2],
) -> ([(StatusCode, String); 2], String, Option<i64>) {
    let state = state().await;
    let raw = get_raw_pool(own_db_url().await).await;
    let app = init_app!(state, rendezvous_password_check(2).await);
    let (id, auth) = signed_in(&raw).await;
    let request = |new_password: &str| {
        test::TestRequest::post()
            .uri("/api/v1/user/me/password")
            .insert_header(auth.clone())
            .set_json(json!({ "current_password": PASSWORD, "new_password": new_password }))
            .to_request()
    };
    let call = |new_password: &'static str| {
        let app = &app;
        let request = request(new_password);
        async move {
            let resp = test::call_service(app, request).await;
            let status = resp.status();
            let body = test::read_body(resp).await;
            (status, String::from_utf8_lossy(&body).to_string())
        }
    };
    let answers = futures_util::future::join(call(new_passwords[0]), call(new_passwords[1])).await;
    // A database of the tests older than MAIR-1415 has no history.
    let history: Option<i64> =
        sqlx::query_scalar("SELECT count(*) FROM password_history WHERE user_id = $1")
            .bind(id)
            .fetch_one(&raw)
            .await
            .ok();
    ([answers.0, answers.1], stored_hash(&raw, id).await, history)
}

/// Exactly one change went through; the other, checked after it, found its current password
/// wrong.
fn one_change_then_a_refusal(answers: &[(StatusCode, String); 2]) {
    let statuses: Vec<StatusCode> = answers.iter().map(|(status, _)| *status).collect();
    assert!(
        statuses.contains(&StatusCode::NO_CONTENT) && statuses.contains(&StatusCode::FORBIDDEN),
        "one change, then a refusal: {answers:?}"
    );
}

#[tokio::test]
async fn mair_1475_two_changes_to_the_same_password_at_once_write_it_once() {
    let (answers, hash, history) =
        change_password_twice_at_once([NEW_PASSWORD, NEW_PASSWORD]).await;
    one_change_then_a_refusal(&answers);
    assert!(core_api::passwords::verify(NEW_PASSWORD, &hash)
        .await
        .unwrap());
    // Only the first password went to the history: the new one was written once.
    if let Some(history) = history {
        assert_eq!(history, 1, "{answers:?}");
    }
}

#[tokio::test]
async fn mair_1475_of_two_changes_at_once_the_second_is_checked_against_the_first() {
    const OTHER_PASSWORD: &str = "Another!Pass789";
    let (answers, hash, history) =
        change_password_twice_at_once([NEW_PASSWORD, OTHER_PASSWORD]).await;
    one_change_then_a_refusal(&answers);
    // The password of the change that went through, never one written over the other.
    let kept = if answers[0].0 == StatusCode::NO_CONTENT {
        NEW_PASSWORD
    } else {
        OTHER_PASSWORD
    };
    assert!(core_api::passwords::verify(kept, &hash).await.unwrap());
    if let Some(history) = history {
        assert_eq!(history, 1, "{answers:?}");
    }
}
