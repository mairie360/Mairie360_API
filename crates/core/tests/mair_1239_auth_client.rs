//! MAIR-1239: the business API cannot read a password hash, so it asks the authentication API
//! whether a password is the one of an account. These tests run the real HTTP client against a
//! local server that stands for the internal route, and check what it sends and how it reads
//! every kind of answer: only a clear "yes" lets a change through, and a service that does not
//! answer properly is an error, never a "wrong password" nor a "right password".
//!
//! Own test binary: no database, and two tests change process environment variables.

use actix_web::{web, App, HttpRequest, HttpResponse, HttpServer};
use core_api::auth_client::{PasswordCheck, PasswordCheckError};
use serial_test::serial;
use std::sync::{Arc, Mutex};

const TOKEN: &str = "mair-1239-internal-token";

/// What the fake internal route received: `(X-Internal-Token, body)`.
type Seen = Arc<Mutex<Vec<(Option<String>, serde_json::Value)>>>;

/// Starts a server whose `POST /internal/v1/passwords/verify` records the call and answers
/// `status` with `body`. Returns its base URL.
async fn fake_auth_api(status: u16, body: &'static str, seen: Seen) -> String {
    fake_route("/internal/v1/passwords/verify", status, body, seen).await
}

/// Starts a server whose `POST <path>` records the call and answers `status` with `body`.
/// Returns its base URL.
async fn fake_route(path: &'static str, status: u16, body: &'static str, seen: Seen) -> String {
    let server = HttpServer::new(move || {
        let seen = seen.clone();
        App::new().route(
            path,
            web::post().to(move |request: HttpRequest, payload: web::Bytes| {
                let seen = seen.clone();
                async move {
                    let token = request
                        .headers()
                        .get("X-Internal-Token")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_string);
                    let json = serde_json::from_slice(&payload).unwrap_or(serde_json::Value::Null);
                    seen.lock().unwrap().push((token, json));
                    HttpResponse::build(actix_web::http::StatusCode::from_u16(status).unwrap())
                        .content_type("application/json")
                        .body(body)
                }
            }),
        )
    })
    .workers(1)
    .bind(("127.0.0.1", 0))
    .unwrap();
    let port = server.addrs()[0].port();
    tokio::spawn(server.run());
    format!("http://127.0.0.1:{port}")
}

async fn answer(status: u16, body: &'static str) -> Result<bool, PasswordCheckError> {
    let url = fake_auth_api(status, body, Seen::default()).await;
    PasswordCheck::for_auth_api(&url, TOKEN.to_string())
        .unwrap()
        .is_password_of(7, "S3cret-password")
        .await
}

#[actix_web::test]
async fn mair_1239_the_check_presents_the_service_secret_and_sends_the_account_and_password() {
    let seen = Seen::default();
    let url = fake_auth_api(200, r#"{"valid":true}"#, seen.clone()).await;
    // A trailing slash in the configured URL must not double the one of the route.
    let check = PasswordCheck::for_auth_api(&format!("{url}/"), TOKEN.to_string()).unwrap();

    assert_eq!(check.is_password_of(7, "S3cret-password").await, Ok(true));

    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0.as_deref(), Some(TOKEN));
    assert_eq!(
        calls[0].1,
        serde_json::json!({"user_id": 7, "password": "S3cret-password"})
    );
}

#[actix_web::test]
async fn mair_1239_a_password_the_authentication_api_refuses_is_not_the_password() {
    assert_eq!(answer(200, r#"{"valid":false}"#).await, Ok(false));
    // Unknown or archived account, malformed password: same answer as a wrong password.
    assert_eq!(answer(404, r#"{"error":"not_found"}"#).await, Ok(false));
    assert_eq!(answer(400, r#"{"error":"bad_request"}"#).await, Ok(false));
}

#[actix_web::test]
async fn mair_1239_an_answer_that_is_not_a_result_never_passes_for_a_checked_password() {
    // A refused service secret, a failing service, a body that is not the contract.
    for (status, body) in [
        (401, r#"{"error":"unauthorized"}"#),
        (500, r#"{"error":"internal"}"#),
        (503, ""),
        (200, r#"{"ok":true}"#),
        (200, "not json"),
    ] {
        let result = answer(status, body).await;
        assert!(
            matches!(result, Err(PasswordCheckError::Unavailable(_))),
            "{status} {body:?} gave {result:?}"
        );
    }
}

#[actix_web::test]
async fn mair_1239_an_unreachable_authentication_api_is_an_error_that_names_no_secret() {
    // A port nothing listens on: bind one, read it, release it.
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let check = PasswordCheck::for_auth_api(&format!("http://127.0.0.1:{port}"), TOKEN.to_string())
        .unwrap();

    let error = check
        .is_password_of(7, "S3cret-password")
        .await
        .expect_err("nothing answers on that port");

    let message = error.to_string();
    assert!(message.starts_with("the authentication API could not check the password"));
    assert!(!message.contains("S3cret-password"), "{message}");
    assert!(!message.contains(TOKEN), "{message}");
}

#[actix_web::test]
#[serial]
async fn mair_1239_the_api_refuses_to_start_without_the_address_or_the_secret() {
    for (url, token, missing) in [
        (None, Some(TOKEN), "AUTH_API_URL"),
        (Some("   "), Some(TOKEN), "AUTH_API_URL"),
        (Some("http://auth:3000"), None, "INTERNAL_API_TOKEN"),
        (Some("http://auth:3000"), Some(""), "INTERNAL_API_TOKEN"),
    ] {
        set_env("AUTH_API_URL", url);
        set_env("INTERNAL_API_TOKEN", token);

        let error = PasswordCheck::from_env()
            .err()
            .expect("must refuse to start");

        assert_eq!(error, format!("{missing} must be set"));
    }
    set_env("AUTH_API_URL", None);
    set_env("INTERNAL_API_TOKEN", None);
}

#[actix_web::test]
#[serial]
async fn mair_1239_the_configured_address_and_secret_are_the_ones_used() {
    let seen = Seen::default();
    let url = fake_auth_api(200, r#"{"valid":true}"#, seen.clone()).await;
    set_env("AUTH_API_URL", Some(&url));
    set_env("INTERNAL_API_TOKEN", Some(TOKEN));

    let check = PasswordCheck::from_env().expect("both variables are set");
    set_env("AUTH_API_URL", None);
    set_env("INTERNAL_API_TOKEN", None);

    assert_eq!(check.is_password_of(7, "S3cret-password").await, Ok(true));
    assert_eq!(seen.lock().unwrap()[0].0.as_deref(), Some(TOKEN));
}

fn set_env(name: &str, value: Option<&str>) {
    match value {
        Some(value) => std::env::set_var(name, value),
        None => std::env::remove_var(name),
    }
}

/// Starts a server standing for the history route (MAIR-1418) and asks it about a password.
async fn reused_answer(status: u16, body: &'static str) -> Result<bool, PasswordCheckError> {
    let url = fake_route(
        "/internal/v1/passwords/reused",
        status,
        body,
        Seen::default(),
    )
    .await;
    PasswordCheck::for_auth_api(&url, TOKEN.to_string())
        .unwrap()
        .is_password_reused(7, "N3w-secret-password")
        .await
}

#[actix_web::test]
async fn mair_1418_the_reuse_check_presents_the_service_secret_and_reads_the_result() {
    let seen = Seen::default();
    let url = fake_route(
        "/internal/v1/passwords/reused",
        200,
        r#"{"reused":true}"#,
        seen.clone(),
    )
    .await;
    let check = PasswordCheck::for_auth_api(&format!("{url}/"), TOKEN.to_string()).unwrap();

    assert_eq!(
        check.is_password_reused(7, "N3w-secret-password").await,
        Ok(true)
    );
    {
        let calls = seen.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0.as_deref(), Some(TOKEN));
        assert_eq!(
            calls[0].1,
            serde_json::json!({"user_id": 7, "password": "N3w-secret-password"})
        );
    }
    assert_eq!(reused_answer(200, r#"{"reused":false}"#).await, Ok(false));
}

#[actix_web::test]
async fn mair_1418_an_unanswered_reuse_check_is_never_read_as_not_reused() {
    // An unknown account, a malformed body, a refused secret, a failing service, an older
    // authentication API without the route, a body that is not the contract.
    for (status, body) in [
        (404, r#"{"error":"not_found"}"#),
        (400, r#"{"error":"bad_request"}"#),
        (401, r#"{"error":"unauthorized"}"#),
        (500, r#"{"error":"internal"}"#),
        (200, r#"{"valid":false}"#),
        (200, "not json"),
    ] {
        let result = reused_answer(status, body).await;
        assert!(
            matches!(result, Err(PasswordCheckError::Unavailable(_))),
            "{status} {body:?} gave {result:?}"
        );
    }
}
