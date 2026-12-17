// Ids are `u64` in the API and INTEGER / BIGINT in Postgres: a plain `as` cast wraps around
// (`4294967301 as i32 == 5`), which made an out-of-range id alias another row (MAIR-422). Convert
// with `database::ids` instead.
#![warn(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

pub mod database;
pub mod endpoints;
pub mod realtime;

use std::sync::Arc;

use actix_web::web;
use mairie360_api_lib::state::AppState;
use object_storage::FileStorage;

use realtime::event_manager::start_internal_event_listener;
use realtime::relay::RedisRelay;

/// What the module runs with inside the single API: its own state (the connection pool opened as
/// its Postgres role) and its realtime state (the WebSocket connections of this instance).
#[derive(Clone)]
pub struct MessageModule {
    pub state: web::Data<AppState>,
    pub realtime: web::Data<realtime::state::AppState>,
    /// The object storage of the attachments; without it they answer `503`.
    pub storage: Option<web::Data<dyn FileStorage>>,
}

impl MessageModule {
    /// Starts the realtime side of the module on `state`: the relay that carries the events
    /// between instances through Redis (when `redis_url` is reachable) and the listener that
    /// delivers them to the connections of this instance. Call it once, inside the runtime.
    #[must_use]
    pub fn start(state: web::Data<AppState>, redis_url: &str) -> Self {
        let relay = RedisRelay::new(redis_url, realtime::relay::CHANNEL);
        let (bus_tx, _bus_rx) = tokio::sync::broadcast::channel(100);
        if let Some(relay) = &relay {
            tokio::spawn(relay.clone().run(bus_tx.clone()));
        }
        let realtime = Arc::new(realtime::state::AppState::new(bus_tx, relay));
        tokio::spawn(start_internal_event_listener(
            realtime.clone(),
            state.get_smart_db().clone(),
        ));
        Self {
            state,
            realtime: web::Data::from(realtime),
            storage: None,
        }
    }

    /// The module without relay nor listener: enough to route and to query, nothing is delivered
    /// to the WebSocket connections.
    #[must_use]
    pub fn idle(state: web::Data<AppState>) -> Self {
        let (bus_tx, _bus_rx) = tokio::sync::broadcast::channel(1);
        Self {
            state,
            realtime: web::Data::new(realtime::state::AppState::new(bus_tx, None)),
            storage: None,
        }
    }

    /// The module with `storage` for the attachments (the bucket of the API, `messages/` prefix).
    #[must_use]
    pub fn with_storage(mut self, storage: web::Data<dyn FileStorage>) -> Self {
        self.storage = Some(storage);
        self
    }
}
