pub mod doc;
pub mod groups;
pub mod roles;
pub mod security_alerts;
pub mod services;
pub mod two_factor_policy;
pub mod users;

use crate::endpoints::admin_guard::admin_guard;
use actix_web::middleware::from_fn;
use actix_web::web;

pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("/admin")
            // On the scope itself, not decided from the path: see `admin_guard` (MAIR-390).
            .wrap(from_fn(admin_guard))
            .configure(groups::config)
            .configure(roles::config)
            .configure(security_alerts::config)
            .configure(services::config)
            .configure(two_factor_policy::config)
            .configure(users::config),
    );
}
