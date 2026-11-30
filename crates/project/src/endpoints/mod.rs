pub mod db_error;
pub mod headers;
pub mod health;
pub mod pagination;
pub mod swagger;
pub mod v1;
pub mod validation;

use actix_web::web;
use mairie360_api_lib::state::AppState;

/// A path segment that is not a valid id answers 400 (as documented on every route) instead of
/// actix's default 404, so a client error is not mistaken for a missing row.
pub(crate) fn path_config() -> web::PathConfig {
    web::PathConfig::default()
        .error_handler(|error, _| actix_web::error::ErrorBadRequest(error.to_string()))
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
