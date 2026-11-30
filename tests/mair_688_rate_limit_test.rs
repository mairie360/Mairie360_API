// The `/api` scope is limited per caller and per route (`rate_limit`), mounted like `main.rs` (token
// checked first, then the budget). Probe routes stand for the business ones.

mod common;
#[allow(dead_code)]
mod session_tokens;

use std::num::NonZeroU32;

use actix_web::middleware::from_fn;
use actix_web::{get, http::StatusCode, test, web, App, HttpResponse};
use mairie360_api::rate_limit::{route_rate_limit, RouteLimiter};
use mairie360_api_lib::security::{AuthenticatedUser, JwtMiddleware, RateLimitConfig};
use mairie360_api_lib::state::AppState;
use mairie360_api_lib::test_setup::queries_setup::{get_shared_db, ADMIN_ID, GROUP_OWNER_ID};

use common::api_db_url;
use session_tokens::{core_token, set_jwt_env};

/// Nothing listens on port 1: no token checked here carries a session id, so Redis is never read.
const UNREACHABLE_REDIS: &str = "redis://127.0.0.1:1";

#[get("/v1/whoami/")]
async fn whoami(user: AuthenticatedUser) -> HttpResponse {
    HttpResponse::Ok().body(user.id.to_string())
}

/// Another route of the same scope, with a budget of its own.
#[get("/v1/other/{id}/")]
async fn other(user: AuthenticatedUser) -> HttpResponse {
    HttpResponse::Ok().body(user.id.to_string())
}

fn limiter(burst: u32) -> RouteLimiter {
    RouteLimiter::new(
        RateLimitConfig {
            per_second: NonZeroU32::MIN,
            burst: NonZeroU32::new(burst).unwrap(),
            trust_forwarded: false,
        },
        &[],
    )
}

#[actix_web::test]
async fn mair_688_each_user_has_their_own_budget_and_a_429_carries_retry_after() {
    set_jwt_env();
    get_shared_db().await;
    let (admin, bob) = (*ADMIN_ID.get().unwrap(), *GROUP_OWNER_ID.get().unwrap());
    let state = AppState::new(UNREACHABLE_REDIS.to_owned(), api_db_url().await).await;
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(state))
            .app_data(limiter(2))
            .service(
                web::scope("/api")
                    .wrap(from_fn(route_rate_limit))
                    .wrap(JwtMiddleware)
                    .service(whoami)
                    .service(other),
            ),
    )
    .await;
    let get = |user: i32| {
        test::TestRequest::get()
            .uri("/api/v1/whoami/")
            .insert_header(("Authorization", format!("Bearer {}", core_token(user))))
            .to_request()
    };

    for _ in 0..2 {
        assert_eq!(
            test::call_service(&app, get(admin)).await.status(),
            StatusCode::OK
        );
    }
    let limited = test::call_service(&app, get(admin)).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry_after: u64 = limited
        .headers()
        .get("retry-after")
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(retry_after >= 1);
    assert_eq!(
        limited.headers().get("x-ratelimit-after"),
        limited.headers().get("retry-after")
    );

    // Another user is not affected by the first one's burst.
    assert_eq!(
        test::call_service(&app, get(bob)).await.status(),
        StatusCode::OK
    );

    // MAIR-1233: the budget is per route. The limited user still reaches another route, whose
    // rows share one budget (`/other/1/` and `/other/2/` are the same route).
    let get_other = |id: u32| {
        test::TestRequest::get()
            .uri(&format!("/api/v1/other/{id}/"))
            .insert_header(("Authorization", format!("Bearer {}", core_token(admin))))
            .to_request()
    };
    assert_eq!(
        test::call_service(&app, get_other(1)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        test::call_service(&app, get_other(2)).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        test::call_service(&app, get_other(3)).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    // An encoded id reaches the same route: it does not get a fresh budget.
    let encoded = test::TestRequest::get()
        .uri("/api/v1/other/%34/")
        .insert_header(("Authorization", format!("Bearer {}", core_token(admin))))
        .to_request();
    assert_eq!(
        test::call_service(&app, encoded).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[actix_web::test]
async fn mair_688_the_429_is_documented_on_operations_inheriting_the_jwt_requirement() {
    use mairie360_api::endpoints::swagger::ApiDoc;

    let spec = ApiDoc::openapi();
    let mut checked = 0;
    for (path, item) in spec["paths"].as_object().expect("paths") {
        for (method, operation) in item.as_object().expect("operations") {
            let public = operation["security"].as_array().is_some_and(Vec::is_empty);
            if !public && path.starts_with("/api/") {
                assert!(
                    operation["responses"]["429"].is_object(),
                    "{method} {path} does not document the 429"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "no protected operation in the contract");
}
