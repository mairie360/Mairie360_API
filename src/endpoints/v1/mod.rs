pub mod search;

use actix_web::web;

use crate::modules::ModuleStates;

/// The `/v1` scope: the scopes of every module, side by side.
///
/// With `states`, each module runs on its own state (Postgres role and pool); without them the
/// modules read the state of the application, which is enough for the tests that only route.
pub fn config(cfg: &mut web::ServiceConfig, states: Option<&ModuleStates>) {
    cfg.service(web::scope("/v1").configure(|cfg| {
        // The global search, over every module; each module keeps its own under its domain.
        cfg.service(web::scope("/search").service(search::global_search));
        calendar_api::endpoints::mount(cfg, states.map(|states| &states.calendar));
        // Before Core's `/admin` scope, which would otherwise take `/admin/elearning`.
        elearning_api::endpoints::mount(cfg, states.map(|states| &states.elearning));
        message_api::endpoints::mount(cfg, states.map(|states| &states.message));
        notification::endpoints::mount(cfg, states.map(|states| &states.notification));
        project_api::endpoints::mount(cfg, states.map(|states| &states.project));
        // Last: its `/admin` and `/user` scopes take every path left under these prefixes. Its
        // handlers read the state of the application, which connects as the role of this module.
        core_api::endpoints::mount(cfg);
    }));
}
