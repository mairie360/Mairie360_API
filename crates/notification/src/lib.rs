// Ids are `u64` in the API and INTEGER / BIGINT in Postgres: a plain `as` cast wraps around
// (MAIR-422). Convert with `mairie360_api_lib::database::db_interface` instead.
#![warn(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

//! The Notification module of the API (MAIR-1394, epic MAIR-1392).
//!
//! Every action that notifies an agent calls [`emit`] in its own transaction and [`publish`] once it
//! is committed (see [`mod@emit`]). The agent lists and consumes their notifications under
//! `/api/v1/notifications`, receives them on a WebSocket on every screen, and by e-mail as they
//! chose (immediately or in a digest).

pub mod database;
pub mod email;
pub mod emit;
pub mod endpoints;
pub mod hub;
pub mod model;
pub mod tasks;

use std::sync::Arc;

use actix_web::web;
use mairie360_api_lib::state::AppState;

pub use emit::{emit, emit_all, publish, Emitted};
pub use hub::NotificationHub;
pub use model::{NotificationInput, NotificationType};

/// What the module runs with inside the single API: the state of the server and the stream of the
/// notifications of this replica.
#[derive(Clone)]
pub struct NotificationModule {
    pub state: web::Data<AppState>,
    pub hub: web::Data<NotificationHub>,
}

impl NotificationModule {
    /// Starts the module on `state`: the stream (relayed through Redis over `redis_url`), the purge,
    /// the notifications of the sign-in alerts, and the mailer when the instance can send. Call it
    /// once, inside the runtime.
    #[must_use]
    pub fn start(state: web::Data<AppState>, redis_url: &str) -> Self {
        let smart_db = state.get_smart_db().clone();
        let hub = NotificationHub::start(smart_db.clone(), Some(redis_url));
        tasks::spawn(smart_db.clone(), hub.clone());
        email::spawn_from_env(smart_db);
        Self {
            state,
            hub: web::Data::from(hub),
        }
    }

    /// The module without relay nor background work: its stream only reaches the connections of
    /// this process. Enough for the tests.
    #[must_use]
    pub fn idle(state: web::Data<AppState>) -> Self {
        let hub: Arc<NotificationHub> = NotificationHub::start(state.get_smart_db().clone(), None);
        Self {
            state,
            hub: web::Data::from(hub),
        }
    }
}
