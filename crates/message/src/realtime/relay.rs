//! Redis pub/sub relay of the chat events, so that every replica of the API notifies the WebSocket
//! connections it holds, whichever replica handled the write. The relay itself is the shared one of
//! the `realtime_delivery` crate (MAIR-1395); this module only names the chat channel.
//!
//! The channel is `<role>:sse:chat-events` (see [`realtime_delivery::relay::channel_name`]). It keeps its name
//! from the SSE era: during a rolling update, old and new replicas must share it.

use crate::realtime::state::ChatEvent;

/// Name of the chat channel, under the key prefix of the role.
pub const CHANNEL: &str = "sse:chat-events";

/// The relay of the chat events.
pub type RedisRelay = realtime_delivery::relay::RedisRelay<ChatEvent>;
