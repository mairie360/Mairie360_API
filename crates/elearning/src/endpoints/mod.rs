pub mod headers;
pub mod health;
pub mod ready;
pub mod swagger;
pub mod v1;
pub mod validation;

use actix_web::{error, web};

/// actix answers `404` when a path segment does not deserialize (`abc` for a `u64` id); the
/// contract documents `400` for it.
pub(crate) fn path_config() -> web::PathConfig {
    web::PathConfig::default().error_handler(|err, _| error::ErrorBadRequest(err.to_string()))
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
