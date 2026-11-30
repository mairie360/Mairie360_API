pub mod admin;
pub mod auth;
pub mod doc;
pub mod groups;
pub mod ressources;
pub mod roles;
pub mod search;
pub mod sessions;
pub mod user;

use actix_web::web;

/// Registers the scopes of the module (`/auth`, `/groups`, `/ressources`, `/roles`, `/sessions`,
/// `/user`, `/admin`) in `cfg`, which is the `/api/v1` scope. Its search sits under `/user/search`.
///
/// The handlers read the state of the application: the server of the single API connects as
/// `core_api`, the role of this module, and holds what [`crate::CoreModule`] registers.
pub fn mount(cfg: &mut web::ServiceConfig) {
    cfg.configure(auth::config)
        .configure(groups::config)
        .configure(ressources::config)
        .configure(roles::config)
        .configure(sessions::config)
        .configure(user::config)
        .configure(admin::config);
}

/// The module alone, as `/v1/...`.
pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(web::scope("/v1").configure(mount));
}
