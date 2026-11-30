pub mod doc;
pub mod events;
pub mod get;
pub mod search;

use actix_web::{web, Scope};
use mairie360_api_lib::state::AppState;

/// The `/calendar` scope: the calendar itself and, under `/calendar/search`, its search.
fn calendar_scope() -> Scope {
    web::scope("/calendar")
        .service(web::scope("/search").configure(search::config))
        .service(get::endpoint::get_calendar)
}

/// Registers the scopes of the module (`/events`, `/calendar`) in `cfg`, which is the `/api/v1`
/// scope.
///
/// With a `state`, every scope carries it together with the module's path configuration, so the
/// handlers run their queries on the module's own connection pool whatever the state of the
/// application around them. Without one they use the state of the application.
pub fn mount(cfg: &mut web::ServiceConfig, state: Option<&web::Data<AppState>>) {
    for scope in [events::scope(), calendar_scope()] {
        cfg.service(own(scope, state));
    }
}

fn own(scope: Scope, state: Option<&web::Data<AppState>>) -> Scope {
    let scope = scope.app_data(super::path_config());
    match state {
        Some(state) => scope.app_data(state.clone()),
        None => scope,
    }
}
