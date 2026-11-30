pub mod error;
pub mod headers;
pub mod health;
pub mod json;
pub mod ready;
pub mod swagger;
pub mod v1;

use actix_web::web;
use mairie360_api_lib::state::AppState;

/// Message of the `400` answered for a path parameter that does not parse. It names the rule,
/// never the value received (MAIR-290).
const INVALID_PATH_MESSAGE: &str = "Invalid path: ids are integers.";

/// A path id that is not an integer answers `400 text/plain`, as the contract documents, instead
/// of actix's default `404` (MAIR-262).
pub(crate) fn path_config() -> web::PathConfig {
    web::PathConfig::default()
        .error_handler(|_, _| actix_web::error::ErrorBadRequest(INVALID_PATH_MESSAGE))
}

/// The module alone, as `/v1/...`: its scopes read the state of the application they are
/// configured in. This is what the tests of the module mount under `/api`.
pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(web::scope("/v1").configure(|cfg| mount(cfg, None)));
}

/// The scopes of the module, to configure in an `/api/v1` scope: the server of the single API
/// passes the module's own `state` (its Postgres role and connection pool), see [`v1::mount`].
pub fn mount(cfg: &mut web::ServiceConfig, state: Option<&web::Data<AppState>>) {
    v1::mount(cfg, state);
}
