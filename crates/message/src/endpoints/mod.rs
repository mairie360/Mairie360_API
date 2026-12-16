pub mod error;
pub mod headers;
pub mod health;
pub mod pagination;
pub mod ready;
pub mod swagger;
pub mod v1;
pub mod validation;

use actix_web::web;

/// Message of the `400` answered for a path parameter that does not parse. It names the rule,
/// never the value received (MAIR-290).
const INVALID_PATH_MESSAGE: &str = "Invalid path: ids are integers.";

/// A path id that is not an integer answers `400 text/plain`, as the contract documents, instead
/// of actix's default `404` (MAIR-262).
pub(crate) fn path_config() -> web::PathConfig {
    web::PathConfig::default()
        .error_handler(|_, _| actix_web::error::ErrorBadRequest(INVALID_PATH_MESSAGE))
}

/// The module alone, as `/v1/chats/...`: its handlers read the states of the application they are
/// configured in. This is what the tests of the module mount under `/api`.
pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(web::scope("/v1").configure(|cfg| v1::mount(cfg, None)));
}

/// The module inside the single API, to configure in the server's `/api/v1` scope: bound to the
/// states of `module` (see [`crate::MessageModule`]), or to those of the application without one.
pub fn mount(cfg: &mut web::ServiceConfig, module: Option<&crate::MessageModule>) {
    v1::mount(
        cfg,
        module.map(|module| (&module.state, &module.realtime, module.storage.as_ref())),
    );
}
