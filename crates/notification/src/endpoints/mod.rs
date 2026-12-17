//! `/api/v1/notifications` (MAIR-1394, MAIR-1395): the notifications of the signed-in agent. An agent
//! only ever reads and consumes their own: every query is bound to the id of the JWT.

pub mod routes;
pub mod swagger;

use actix_web::{error, web};

use crate::NotificationModule;

/// Message of the `400` answered for an id or a query that does not parse. It names the rule,
/// never the value received (MAIR-290).
pub const INVALID_REQUEST_MESSAGE: &str =
    "Invalid request: `limit` is 1 to 100, `before` and `notification_id` are positive integers.";

fn path_config() -> web::PathConfig {
    web::PathConfig::default().error_handler(|_, _| error::ErrorBadRequest(INVALID_REQUEST_MESSAGE))
}

fn query_config() -> web::QueryConfig {
    web::QueryConfig::default()
        .error_handler(|_, _| error::ErrorBadRequest(INVALID_REQUEST_MESSAGE))
}

/// The module alone, as `/v1/...`: its handlers read the state and the hub of the application they
/// are configured in. This is what the tests of the module mount under `/api`.
pub fn config(cfg: &mut web::ServiceConfig) {
    cfg.service(web::scope("/v1").configure(|cfg| mount(cfg, None)));
}

/// The scope of the module, to configure in the server's `/api/v1` scope: bound to the state and
/// the hub of `module`, or to those of the application without one.
pub fn mount(cfg: &mut web::ServiceConfig, module: Option<&NotificationModule>) {
    let mut scope = web::scope("/notifications")
        .app_data(path_config())
        .app_data(query_config());
    if let Some(module) = module {
        scope = scope
            .app_data(module.state.clone())
            .app_data(module.hub.clone());
    }
    cfg.service(
        scope
            .service(routes::unread_count)
            .service(routes::stream)
            .service(routes::list)
            .service(routes::consume_all)
            .service(routes::consume),
    );
}
