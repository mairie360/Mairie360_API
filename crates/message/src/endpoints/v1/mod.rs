pub mod direct;
pub mod doc;
pub mod get;
pub mod id;
pub mod post;
pub mod search;
pub mod unread;
pub mod ws;

use actix_web::{web, Scope};
use mairie360_api_lib::state::AppState;

use crate::realtime::state::AppState as RealtimeState;

/// Registers the `/chats` scope, which holds every route of the module, in `cfg`, which is the
/// `/api/v1` scope.
///
/// With `states`, the scope carries the module's own state (its connection pool) and its
/// realtime state (the connections of this instance), together with the module's path
/// configuration. Without them the handlers use the states of the application.
pub fn mount(
    cfg: &mut web::ServiceConfig,
    states: Option<(&web::Data<AppState>, &web::Data<RealtimeState>)>,
) {
    let scope = chats_scope().app_data(super::path_config());
    cfg.service(match states {
        Some((state, realtime)) => scope.app_data(state.clone()).app_data(realtime.clone()),
        None => scope,
    });
}

fn chats_scope() -> Scope {
    web::scope("/chats")
        .service(get::endpoint::get_chats)
        .service(post::endpoint::create_chat)
        .service(ws::endpoint::websocket_route)
        // Before `id`: `/{chat_id}` would take `/direct` or `/search` and refuse them as non-integer
        // ids.
        .configure(direct::config)
        .service(actix_web::web::scope("/search").configure(search::config))
        .configure(unread::config)
        .configure(id::config)
}
