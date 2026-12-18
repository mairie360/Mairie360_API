//! Feature flags read at startup (MAIR-1461): a route behind `feature_gate` answers `404` while its
//! flag is off and normally while it is on; the routes without a flag (and the JWT gate in front of
//! them) are unchanged; every stack turns every feature on.

mod common;
#[allow(dead_code)]
mod session_tokens;

use std::fs;
use std::path::Path;

use actix_web::{get, http::StatusCode, test as actix_test, web, App, HttpResponse};
use mairie360_api::endpoints::{headers::default_headers, health};
use mairie360_api_lib::features::{feature_gate, FeatureFlags};
use mairie360_api_lib::security::{AuthenticatedUser, JwtMiddleware};
use mairie360_api_lib::state::AppState;
use mairie360_api_lib::test_setup::queries_setup::{get_shared_db, ADMIN_ID};

use common::api_db_url;
use session_tokens::{core_token, set_jwt_env};

/// Nothing listens on port 1: no token checked here carries a session id, so Redis is never read.
const UNREACHABLE_REDIS: &str = "redis://127.0.0.1:1";
/// The flag of the test-only feature below.
const PROBE_FLAG: &str = "feature-probe";

/// Stands for a route of a feature behind a flag.
#[get("/")]
async fn gated_probe(user: AuthenticatedUser) -> HttpResponse {
    HttpResponse::Ok().body(format!("feature for {}", user.id))
}

/// Stands for any route without a flag.
#[get("/v1/whoami/")]
async fn whoami(user: AuthenticatedUser) -> HttpResponse {
    HttpResponse::Ok().body(user.id.to_string())
}

struct Answer {
    status: StatusCode,
    content_type: Option<String>,
    body: String,
}

/// Calls `path` on an app shaped like `main.rs`: the flags as app data of the whole application,
/// its default headers, the public probes, and the `/api` scope behind `JwtMiddleware` holding the gated feature (inside
/// the JWT gate, as `CLAUDE.md` asks) and a route without a flag.
async fn call(flags: Option<FeatureFlags>, path: &str, bearer: Option<&str>) -> Answer {
    set_jwt_env();
    let state = AppState::new(UNREACHABLE_REDIS.to_owned(), api_db_url().await).await;
    let mut app = App::new().app_data(web::Data::new(state));
    if let Some(flags) = flags {
        app = app.app_data(web::Data::new(flags));
    }
    let app = actix_test::init_service(
        app.wrap(default_headers()).service(health::health).service(
            web::scope("/api")
                .wrap(JwtMiddleware)
                .service(
                    web::scope("/v1/feature-probe")
                        .wrap(feature_gate(PROBE_FLAG))
                        .service(gated_probe),
                )
                .service(whoami),
        ),
    )
    .await;

    let mut request = actix_test::TestRequest::get().uri(path);
    if let Some(bearer) = bearer {
        request = request.insert_header(("Authorization", format!("Bearer {bearer}")));
    }
    let response = match actix_test::try_call_service(&app, request.to_request()).await {
        Ok(response) => response.map_into_boxed_body().into_parts().1,
        Err(error) => error.error_response(),
    };
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .map(|value| value.to_str().unwrap_or_default().to_owned());
    let body = actix_web::body::to_bytes(response.into_body())
        .await
        .expect("readable body");
    Answer {
        status,
        content_type,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

async fn admin_token() -> (i32, String) {
    get_shared_db().await;
    let admin = *ADMIN_ID.get().expect("seeded admin");
    (admin, core_token(admin))
}

/// A hidden feature answers an empty `404`, like a path no route matches.
fn assert_hidden(answer: &Answer) {
    assert_eq!(answer.status, StatusCode::NOT_FOUND);
    assert_eq!(answer.body, "");
}

/// Same status, same body, same content type.
fn assert_same_answer(hidden: &Answer, unknown: &Answer) {
    assert_eq!(
        (hidden.status, &hidden.body, &hidden.content_type),
        (unknown.status, &unknown.body, &unknown.content_type)
    );
}

#[actix_web::test]
async fn mair_1461_an_enabled_feature_answers() {
    let (admin, token) = admin_token().await;
    for flags in [FeatureFlags::parse(PROBE_FLAG), FeatureFlags::all()] {
        let answer = call(Some(flags), "/api/v1/feature-probe/", Some(&token)).await;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.body, format!("feature for {admin}"));
    }
}

#[actix_web::test]
async fn mair_1461_a_disabled_feature_answers_404() {
    let (_, token) = admin_token().await;
    for flags in [
        Some(FeatureFlags::none()),
        Some(FeatureFlags::parse("another-feature")),
        // No configuration at all: every feature is off.
        None,
    ] {
        assert_hidden(&call(flags, "/api/v1/feature-probe/", Some(&token)).await);
    }
}

#[actix_web::test]
async fn mair_1461_a_disabled_feature_looks_like_an_unknown_route() {
    // Without a valid token the JWT gate answers first, as for any path under /api.
    let hidden = call(Some(FeatureFlags::none()), "/api/v1/feature-probe/", None).await;
    let unknown = call(Some(FeatureFlags::none()), "/api/v1/no-such-route/", None).await;
    assert_eq!(hidden.status, StatusCode::UNAUTHORIZED);
    assert_same_answer(&hidden, &unknown);

    // With one, both are the same empty 404: nothing tells a disabled feature is mounted.
    let (_, token) = admin_token().await;
    let hidden = call(
        Some(FeatureFlags::none()),
        "/api/v1/feature-probe/",
        Some(&token),
    )
    .await;
    let unknown = call(
        Some(FeatureFlags::none()),
        "/api/v1/no-such-route/",
        Some(&token),
    )
    .await;
    assert_hidden(&hidden);
    assert_same_answer(&hidden, &unknown);
}

#[actix_web::test]
async fn mair_1461_an_enabled_feature_keeps_the_jwt_gate() {
    let answer = call(Some(FeatureFlags::all()), "/api/v1/feature-probe/", None).await;
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED);
}

#[actix_web::test]
async fn mair_1461_routes_without_a_flag_are_unchanged() {
    let (admin, token) = admin_token().await;
    for flags in [Some(FeatureFlags::none()), Some(FeatureFlags::all()), None] {
        let answer = call(flags.clone(), "/api/v1/whoami/", Some(&token)).await;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.body, admin.to_string());
        assert_eq!(
            call(flags.clone(), "/api/v1/whoami/", None).await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(call(flags, "/health", None).await.status, StatusCode::OK);
    }
}

#[test]
fn mair_1461_main_reads_the_flags_once_and_shares_them_with_every_module() {
    let main = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs"))
        .expect("src/main.rs");
    assert!(main.contains("FeatureFlags::from_env()"));
    assert!(main.contains(".app_data(feature_flags.clone())"));
}

/// The block of service `name` in a compose file (its lines up to the next service).
fn service<'a>(compose: &'a str, name: &str) -> &'a str {
    let header = format!("\n  {name}:\n");
    let start = compose
        .find(&header)
        .unwrap_or_else(|| panic!("service {name} is missing"));
    let body = &compose[start + header.len()..];
    let end = body
        .match_indices("\n  ")
        .find(|(index, _)| {
            body[index + 3..]
                .chars()
                .next()
                .is_some_and(|c| c != ' ' && c != '#')
        })
        .map_or(body.len(), |(index, _)| index);
    &body[..end]
}

#[test]
fn mair_1461_every_stack_turns_every_feature_on() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut stacks: Vec<_> = fs::read_dir(root)
        .expect("repository root")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("docker-compose") && name.ends_with(".yml"))
        .collect();
    stacks.sort();
    assert!(stacks.len() >= 6, "the stacks are found: {stacks:?}");
    for name in stacks {
        let compose = fs::read_to_string(root.join(&name)).expect("compose file");
        let api = service(&compose, "mairie360");
        assert!(
            api.lines()
                .filter(|line| !line.trim_start().starts_with('#'))
                .any(|line| line.trim() == "FEATURE_FLAGS: \"*\""),
            "{name}: the API service must get `FEATURE_FLAGS: \"*\"`"
        );
    }
}
