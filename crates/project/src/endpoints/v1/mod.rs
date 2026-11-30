pub mod doc;
pub mod project_groups;
pub mod project_templates;
pub mod projects;
pub mod search;
pub mod tasks;

use actix_web::{web, Scope};
use mairie360_api_lib::state::AppState;

/// Registers the scopes of the module (`/projects`, `/project-templates`, `/project-groups`,
/// `/tasks`) in `cfg`, which is the `/api/v1` scope.
///
/// With a `state`, every scope carries it together with the module's path configuration, so the
/// handlers run their queries on the module's own connection pool whatever the state of the
/// application around them. Without one they use the state of the application.
pub fn mount(cfg: &mut web::ServiceConfig, state: Option<&web::Data<AppState>>) {
    for scope in [
        projects::scope(),
        project_templates::scope(),
        project_groups::scope(),
        tasks::scope(),
    ] {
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
