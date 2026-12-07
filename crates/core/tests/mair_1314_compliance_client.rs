//! MAIR-1314: the erasure of an account is run by the compliance service. These tests run the real
//! HTTP client against a local server that stands for the erasure route of the service, and check
//! what it sends and how it reads every kind of answer.
//!
//! Own test binary: no database, and one test changes process environment variables.

use actix_web::{web, App, HttpRequest, HttpResponse, HttpServer};
use core_api::compliance_client::{ComplianceErasure, ErasureError};
use serial_test::serial;
use std::sync::{Arc, Mutex};

const TOKEN: &str = "mair-1314-compliance-service-token";

/// What the fake route received: `(X-Internal-Token, path)`.
type Seen = Arc<Mutex<Vec<(Option<String>, String)>>>;

/// Starts a server whose `POST /api/v1/erasures/{id}` records the call and answers `status` with
/// `body`. Returns its base URL.
async fn fake_compliance(status: u16, body: &'static str, seen: Seen) -> String {
    let server = HttpServer::new(move || {
        let seen = seen.clone();
        App::new().route(
            "/api/v1/erasures/{id}",
            web::post().to(move |request: HttpRequest| {
                let seen = seen.clone();
                async move {
                    let token = request
                        .headers()
                        .get("X-Internal-Token")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_string);
                    seen.lock()
                        .unwrap()
                        .push((token, request.path().to_string()));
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

const ERASED: &str = r#"{"steps":[{"step":"resend","status":"done"},{"step":"database","status":"done"},{"step":"s3","status":"failed"},{"step":"redis","status":"done"},{"step":"backup_key","status":"done"}],"anonymization":{"user_id":7,"already_anonymized":false,"handed_over_to":1,"deleted_private_events":2,"revoked_sessions":["6f0c2b8e-1f3a-4d5b-9c7e-2a1b3c4d5e6f"]}}"#;

#[actix_web::test]
async fn mair_1314_the_erasure_presents_the_service_secret_and_reads_the_steps() {
    let seen = Seen::default();
    let url = fake_compliance(202, ERASED, seen.clone()).await;
    let outcome = ComplianceErasure::for_compliance_api(&format!("{url}/"), TOKEN.to_string())
        .unwrap()
        .erase(7)
        .await
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![(Some(TOKEN.to_string()), "/api/v1/erasures/7".to_string())]
    );
    assert!(outcome.anonymized());
    assert_eq!(outcome.pending_steps(), vec!["s3".to_string()]);
    let anonymization = outcome.anonymization.unwrap();
    assert_eq!(anonymization.handed_over_to, Some(1));
    assert_eq!(anonymization.revoked_sessions.len(), 1);
}

#[actix_web::test]
async fn mair_1314_refused_and_unknown_accounts_are_not_errors_of_the_service() {
    let url = fake_compliance(409, r#"{"reason":"no_admin"}"#, Seen::default()).await;
    let refused = ComplianceErasure::for_compliance_api(&url, TOKEN.to_string())
        .unwrap()
        .erase(7)
        .await;
    assert_eq!(refused, Err(ErasureError::Refused("no_admin".to_string())));

    let url = fake_compliance(404, "{}", Seen::default()).await;
    let unknown = ComplianceErasure::for_compliance_api(&url, TOKEN.to_string())
        .unwrap()
        .erase(7)
        .await;
    assert_eq!(unknown, Err(ErasureError::UnknownUser));
}

#[actix_web::test]
async fn mair_1314_a_service_that_answers_something_else_is_unavailable() {
    for (status, body) in [
        (401, "Missing or invalid service token."),
        (500, "{}"),
        (202, "not json"),
    ] {
        let url = fake_compliance(status, body, Seen::default()).await;
        let answer = ComplianceErasure::for_compliance_api(&url, TOKEN.to_string())
            .unwrap()
            .erase(7)
            .await;
        match answer {
            Err(ErasureError::Unavailable(reason)) => {
                assert!(!reason.contains(TOKEN), "{status}: the secret leaked");
            }
            other => panic!("{status}: expected Unavailable, got {other:?}"),
        }
    }
}

#[actix_web::test]
async fn mair_1314_an_unreachable_service_is_unavailable() {
    // Nothing listens on port 9 of the loopback.
    let answer = ComplianceErasure::for_compliance_api("http://127.0.0.1:9", TOKEN.to_string())
        .unwrap()
        .erase(7)
        .await;
    assert!(matches!(answer, Err(ErasureError::Unavailable(_))));
}

#[test]
#[serial]
fn mair_1314_the_api_refuses_to_start_without_the_address_or_the_secret() {
    for (url, token) in [
        (None, Some(TOKEN)),
        (Some("http://compliance:3004"), None),
        (Some("http://compliance:3004"), Some("  ")),
    ] {
        set_env("COMPLIANCE_API_URL", url);
        set_env("COMPLIANCE_API_TOKEN", token);
        assert!(ComplianceErasure::from_env().is_err(), "{url:?} {token:?}");
    }
    set_env("COMPLIANCE_API_URL", Some("http://compliance:3004"));
    set_env("COMPLIANCE_API_TOKEN", Some(TOKEN));
    assert!(ComplianceErasure::from_env().is_ok());
    set_env("COMPLIANCE_API_URL", None);
    set_env("COMPLIANCE_API_TOKEN", None);
}

fn set_env(name: &str, value: Option<&str>) {
    match value {
        Some(value) => std::env::set_var(name, value),
        None => std::env::remove_var(name),
    }
}
