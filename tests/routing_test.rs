mod common;

use actix_web::{http::Method, test, web, App, HttpResponse};
use mairie360_api::endpoints::swagger::ApiDoc;
use mairie360_api::endpoints::{config, health};
use mairie360_api_lib::state::AppState;

// Every operation published in the OpenAPI contract (the one the `@mairie360/<name>-api-openapi` package is
// generated from) must hit an actix route that is really mounted, the way `main.rs` mounts them. No database
// nor JWT is needed: a missing route falls through to the default service (418), a routed one fails further on
// (data, JWT, body). It catches a `#[utoipa::path]` whose path differs from the actix one, e.g. a missing
// trailing slash (`path = ""` instead of `path = "/"` under a nest without one).
#[actix_web::test]
async fn every_published_operation_is_routed() {
    // The `AdminMiddleware` in front of the administration routes reads the state of the
    // application before anything else: it gets the shared test database (Redis is absent, its
    // failures are silent). A request without JWT never reaches SQL.
    let state = AppState::new("redis://127.0.0.1:1".to_owned(), common::api_db_url().await).await;
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(state))
            .service(health::health)
            .service(health::ready)
            // Like `main.rs`: the session refresh needs no JWT and sits before the scope.
            .configure(core_api::endpoints::public_config)
            .service(web::scope("/api").configure(config))
            .default_service(web::to(HttpResponse::ImATeapot)),
    )
    .await;

    let document = ApiDoc::openapi();
    let paths = document["paths"].as_object().expect("paths");
    let mut checked = 0;
    let mut unrouted = Vec::new();

    for (template, operations) in paths {
        if template.contains("//") {
            unrouted.push(format!("empty segment in {template}"));
        }
        let uri = template
            .split('/')
            .map(|segment| {
                if segment.starts_with('{') {
                    "1"
                } else {
                    segment
                }
            })
            .collect::<Vec<_>>()
            .join("/");

        for method in operations.as_object().expect("operations").keys() {
            let method = Method::from_bytes(method.to_uppercase().as_bytes()).expect("HTTP method");
            let request = test::TestRequest::default()
                .method(method.clone())
                .uri(&uri)
                .to_request();
            // A middleware rejection (401/403) comes back as an `Err`: the route exists.
            let status = match test::try_call_service(&app, request).await {
                Ok(response) => response.status(),
                Err(error) => error.as_response_error().status_code(),
            };
            checked += 1;
            if status.as_u16() == 418 {
                unrouted.push(format!("{method} {template}"));
            }
        }
    }

    assert!(checked > 0, "no operation found in the contract");
    assert!(
        unrouted.is_empty(),
        "published operations without an actix route: {unrouted:?}"
    );
}
