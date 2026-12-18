//! Which agents are online: those with at least one WebSocket open, on any replica.
//!
//! Each replica knows its own connections; it also writes one short-lived Redis key per connected
//! agent, refreshed with the ping of the socket, so that the other replicas see it. Nothing is
//! deleted on disconnect (another replica may hold a connection of the same agent): the key
//! expires, so an agent stays online for at most [`PRESENCE_TTL_SECONDS`] after leaving.

use futures_util::stream::{self, StreamExt};
use mairie360_api_lib::state::AppState as ApiState;

use crate::endpoints::v1::get::view::ChatView;
use crate::realtime::state::AppState;

/// Redis reads made at once when a page of chats is annotated.
const CONCURRENT_CHECKS: usize = 16;

/// Three pings (15 s apart) may be lost before a connected agent is shown offline.
pub const PRESENCE_TTL_SECONDS: u64 = 45;

fn key(user_id: u64) -> String {
    format!("presence:{user_id}")
}

/// Records that `user_id` has a connection open right now. A Redis failure only costs the other
/// replicas the information.
pub async fn mark_online(api_state: &ApiState, user_id: u64) {
    let written = api_state
        .get_redis()
        .set_ex(&key(user_id), 1, PRESENCE_TTL_SECONDS)
        .await;
    if let Err(e) = written {
        tracing::debug!(user_id, "Presence not shared: {e}");
    }
}

/// Whether `user_id` is connected, to this replica or to another one.
pub async fn is_online(state: Option<&AppState>, api_state: &ApiState, user_id: u64) -> bool {
    if state.is_some_and(|state| !state.connections_of(user_id).is_empty()) {
        return true;
    }
    api_state
        .get_redis()
        .key_exist(&key(user_id))
        .await
        .unwrap_or_else(|e| {
            tracing::debug!(user_id, "Presence not read: {e}");
            false
        })
}

/// Fills `contact_online` on the direct chats; group chats keep `null`. Without a realtime state
/// (a server that mounts the module without one) only Redis is asked.
pub async fn annotate(state: Option<&AppState>, api_state: &ApiState, chats: &mut [ChatView]) {
    let contacts: Vec<Option<u64>> = chats.iter().map(ChatView::contact_id).collect();
    let online: Vec<Option<bool>> = stream::iter(contacts)
        .map(|contact| async move {
            match contact {
                Some(id) => Some(is_online(state, api_state, id).await),
                None => None,
            }
        })
        .buffered(CONCURRENT_CHECKS)
        .collect()
        .await;
    for (chat, online) in chats.iter_mut().zip(online) {
        if let Some(online) = online {
            chat.set_contact_online(online);
        }
    }
}
