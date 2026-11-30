pub mod admin;
pub mod doc;
pub mod formations;
pub mod search;

use actix_web::web;

use crate::ElearningModule;

/// Registers the scopes of the module (`/formations`, `/admin/elearning`) in `cfg`, which is the
/// `/api/v1` scope.
///
/// With a `module`, both scopes carry its state (the module's own connection pool) and its file
/// storage, together with the module's path configuration. Without one the handlers use what the
/// application holds.
pub fn mount(cfg: &mut web::ServiceConfig, module: Option<&ElearningModule>) {
    let formations = formations::scope().app_data(super::path_config());
    cfg.service(match module {
        Some(module) => formations
            .app_data(module.state.clone())
            .app_data(module.storage.clone()),
        None => formations,
    });
    admin::configure(cfg, module);
}
