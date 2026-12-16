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
use object_storage::FileStorage;

use crate::realtime::state::AppState as RealtimeState;

/// What the scope of the module carries: its state, its realtime state and, when configured, the
/// object storage of the attachments.
pub type ModuleStates<'a> = (
    &'a web::Data<AppState>,
    &'a web::Data<RealtimeState>,
    Option<&'a web::Data<dyn FileStorage>>,
);

/// Registers the `/chats` scope, which holds every route of the module, in `cfg`, which is the
/// `/api/v1` scope.
///
/// With `states`, the scope carries the module's own state (its connection pool), its
/// realtime state (the connections of this instance) and the object storage of the attachments,
/// together with the module's path configuration. Without them the handlers use the states of the application.
pub fn mount(cfg: &mut web::ServiceConfig, states: Option<ModuleStates<'_>>) {
    let scope = chats_scope().app_data(super::path_config());
    cfg.service(match states {
        Some((state, realtime, storage)) => {
            let scope = scope.app_data(state.clone()).app_data(realtime.clone());
            match storage {
                Some(storage) => scope.app_data(storage.clone()),
                None => scope,
            }
        }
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
