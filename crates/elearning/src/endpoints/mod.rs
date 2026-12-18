pub mod headers;
pub mod health;
pub mod ready;
pub mod swagger;
pub mod v1;
pub mod validation;

use actix_web::{error, web};

/// Message of the `400` answered for a path parameter that does not parse. It names the rule,
/// never the value received, like the other modules.
const INVALID_PATH_MESSAGE: &str = "Invalid path: ids are integers.";

/// actix answers `404` when a path segment does not deserialize (`abc` for a `u64` id); the
/// contract documents `400` for it.
pub(crate) fn path_config() -> web::PathConfig {
    web::PathConfig::default().error_handler(|_, _| error::ErrorBadRequest(INVALID_PATH_MESSAGE))
}

/// The module alone, as `/v1/...`: its handlers read the state and the storage of the application
/// they are configured in. This is what the tests of the module mount under `/api`.
pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(web::scope("/v1").configure(|cfg| v1::mount(cfg, None)));
}

/// The module inside the single API, to configure in the server's `/api/v1` scope: bound to the
/// state and the storage of `module`, or to those of the application without one.
pub fn mount(cfg: &mut web::ServiceConfig, module: Option<&crate::ElearningModule>) {
    v1::mount(cfg, module);
}

#[cfg(test)]
mod tests {
    use super::{path_config, INVALID_PATH_MESSAGE};
    use actix_web::http::header::CONTENT_TYPE;
    use actix_web::{http::StatusCode, test, web, App, HttpResponse};

    /// A path id that is not an integer answers the fixed `400 text/plain`, never actix's text
    /// that quotes the value received.
    #[actix_web::test]
    async fn a_path_id_that_is_not_an_integer_answers_the_fixed_400() {
        let app = test::init_service(App::new().app_data(path_config()).route(
            "/items/{id}",
            web::get().to(|id: web::Path<u64>| async move {
                HttpResponse::Ok().body(id.into_inner().to_string())
            }),
        ))
        .await;

        let resp = test::call_service(
            &app,
            test::TestRequest::get().uri("/items/abc").to_request(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        assert!(resp
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/plain"));
        assert_eq!(test::read_body(resp).await, INVALID_PATH_MESSAGE);

        let resp =
            test::call_service(&app, test::TestRequest::get().uri("/items/7").to_request()).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
