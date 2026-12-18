//! Redis pub/sub relay of the realtime events, so that every replica of the API notifies the
//! WebSocket connections it holds, whichever replica handled the write (extracted from the Message
//! module, MAIR-1395).
//!
//! Each replica publishes its events on one channel and subscribes to it; what it receives is
//! pushed on its local bus. The channel is `<role>:<name>`, `<role>` being the key prefix of
//! `mairie360_api_lib` (username of `REDIS_URL`, see `resolve_key_prefix`): the platform's Redis ACL
//! only grants a role `PUBLISH` / `SUBSCRIBE` on `&<role>:*`. A local Redis without ACL uses `<name>`.
//! One relay carries one type of event; each module names its own channel.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use mairie360_api_lib::redis::redis_interface::resolve_key_prefix;
use redis::aio::MultiplexedConnection;
use redis::AsyncCommands;
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::sync::{broadcast, Mutex};

const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Payload published right after subscribing: receiving it proves the subscription works.
/// redis-rs drops the error reply of `SUBSCRIBE` (an ACL `NOPERM` looks like a success).
const PROBE: &str = "probe";
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// The relay of the events of type `T` (serialized as JSON on the channel).
pub struct RedisRelay<T> {
    client: redis::Client,
    channel: String,
    publisher: Mutex<Option<MultiplexedConnection>>,
    subscribed: AtomicBool,
    events: PhantomData<fn() -> T>,
}

/// The channel `name` under the key prefix of `redis_url` (`<role>:<name>`), `name` without one.
pub fn channel_name(redis_url: &str, name: &str) -> String {
    match resolve_key_prefix(redis_url) {
        Some(prefix) => format!("{prefix}:{name}"),
        None => name.to_string(),
    }
}

impl<T> RedisRelay<T>
where
    T: Serialize + DeserializeOwned + Clone + Send + 'static,
{
    /// Relay over `redis_url` on the channel `name` (prefixed, see [`channel_name`]), or `None`
    /// when the URL cannot be parsed (the API then only notifies its own connections).
    pub fn new(redis_url: &str, name: &str) -> Option<Arc<Self>> {
        Self::with_channel(redis_url, &channel_name(redis_url, name))
    }

    /// Relay over `redis_url` on an explicit channel.
    pub fn with_channel(redis_url: &str, channel: &str) -> Option<Arc<Self>> {
        match redis::Client::open(redis_url) {
            Ok(client) => Some(Arc::new(Self {
                client,
                channel: channel.to_string(),
                publisher: Mutex::new(None),
                subscribed: AtomicBool::new(false),
                events: PhantomData,
            })),
            Err(e) => {
                tracing::warn!("Real-time relay disabled, invalid Redis URL: {e}");
                None
            }
        }
    }

    pub fn channel(&self) -> &str {
        &self.channel
    }

    /// Whether this replica currently receives the channel.
    pub fn is_subscribed(&self) -> bool {
        self.subscribed.load(Ordering::Acquire)
    }

    /// Publishes `event` on the channel; `false` (logged) when Redis cannot be reached.
    pub async fn publish(&self, event: &T) -> bool {
        match serde_json::to_string(event) {
            Ok(payload) => self.publish_payload(payload).await,
            Err(e) => {
                tracing::error!("Failed to serialize the realtime event: {e}");
                false
            }
        }
    }

    async fn publish_payload(&self, payload: String) -> bool {
        let mut guard = self.publisher.lock().await;
        if guard.is_none() {
            match self.client.get_multiplexed_async_connection().await {
                Ok(connection) => *guard = Some(connection),
                Err(e) => {
                    tracing::warn!("Real-time relay: cannot connect to Redis to publish: {e}");
                    return false;
                }
            }
        }
        let Some(connection) = guard.as_mut() else {
            return false;
        };
        match connection
            .publish::<_, _, i64>(&self.channel, payload)
            .await
        {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!("Real-time relay: publish failed: {e}");
                // Reconnect on the next event.
                *guard = None;
                false
            }
        }
    }

    /// Subscribes to the channel and pushes every event received on `bus`, forever: a lost
    /// connection is retried with an exponential backoff (1 s up to 30 s).
    pub async fn run(self: Arc<Self>, bus: broadcast::Sender<T>) {
        let mut backoff = Duration::from_secs(1);
        loop {
            match self.client.get_async_pubsub().await {
                Ok(mut pubsub) => match pubsub.subscribe(&self.channel).await {
                    Ok(()) => {
                        let mut messages = pubsub.on_message();
                        if self.confirm_subscription(&mut messages, &bus).await {
                            self.subscribed.store(true, Ordering::Release);
                            backoff = Duration::from_secs(1);
                            while let Some(message) = messages.next().await {
                                forward(message.get_payload_bytes(), &bus);
                            }
                            tracing::warn!(
                                "Real-time relay: Redis subscription lost, reconnecting"
                            );
                        } else {
                            tracing::warn!(
                                "Real-time relay: no message received on {}, check the Redis ACL \
                                 (`&<role>:*`, `+publish`, `+subscribe`)",
                                self.channel
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Real-time relay: cannot subscribe to {}: {e}", self.channel)
                    }
                },
                Err(e) => {
                    tracing::warn!("Real-time relay: cannot connect to Redis to subscribe: {e}")
                }
            }
            self.subscribed.store(false, Ordering::Release);
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(MAX_BACKOFF);
        }
    }
}

impl<T> RedisRelay<T>
where
    T: Serialize + DeserializeOwned + Clone + Send + 'static,
{
    /// Publishes [`PROBE`] and waits for it (or any message) on `messages`, forwarding the events
    /// received meanwhile.
    async fn confirm_subscription(
        &self,
        messages: &mut (impl futures_util::Stream<Item = redis::Msg> + Unpin),
        bus: &broadcast::Sender<T>,
    ) -> bool {
        if !self.publish_payload(PROBE.to_string()).await {
            return false;
        }
        tokio::time::timeout(PROBE_TIMEOUT, async {
            match messages.next().await {
                Some(message) => {
                    forward(message.get_payload_bytes(), bus);
                    true
                }
                None => false,
            }
        })
        .await
        .unwrap_or(false)
    }
}

/// Pushes the event of a channel message on the local bus; probes are skipped.
fn forward<T: DeserializeOwned>(payload: &[u8], bus: &broadcast::Sender<T>) {
    if payload == PROBE.as_bytes() {
        return;
    }
    match serde_json::from_slice::<T>(payload) {
        // No receiver (listener not started yet) is not an error.
        Ok(event) => {
            let _ = bus.send(event);
        }
        // Without the value serde quotes: a malformed event may carry a message (MAIR-290).
        Err(e) => tracing::warn!(
            "Real-time relay: ignored malformed event: {}",
            mairie360_api_lib::error::describe_json_error(&e)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
    struct Event {
        user: u64,
    }

    #[test]
    fn the_channel_is_named_after_the_role_of_the_redis_url() {
        let name = channel_name("redis://notification:secret@localhost:6379", "events");
        assert!(name.ends_with("events"), "{name}");
    }

    #[test]
    fn an_unparsable_url_gives_no_relay_and_a_valid_one_names_its_channel() {
        assert!(RedisRelay::<Event>::with_channel("not a url", "c").is_none());
        let relay = RedisRelay::<Event>::with_channel("redis://127.0.0.1:1", "c").unwrap();
        assert_eq!(relay.channel(), "c");
        assert!(!relay.is_subscribed());
        assert!(RedisRelay::<Event>::new("redis://127.0.0.1:1", "x").is_some());
    }

    #[tokio::test]
    async fn publishing_without_redis_reports_false() {
        let relay = RedisRelay::<Event>::with_channel("redis://127.0.0.1:1", "c").unwrap();
        assert!(!relay.publish(&Event { user: 1 }).await);
    }

    #[test]
    fn forward_pushes_events_and_skips_probes_and_malformed_payloads() {
        let (bus, mut events) = broadcast::channel::<Event>(4);
        forward(b"probe", &bus);
        forward(b"not json", &bus);
        assert!(events.try_recv().is_err());
        forward(br#"{"user":9}"#, &bus);
        assert_eq!(events.try_recv().unwrap(), Event { user: 9 });
        // No receiver is not an error.
        drop(events);
        forward(br#"{"user":9}"#, &bus);
    }

    #[tokio::test]
    async fn the_subscription_loop_retries_while_redis_is_unreachable() {
        let relay = RedisRelay::<Event>::with_channel("redis://127.0.0.1:1", "c").unwrap();
        let (bus, _events) = broadcast::channel::<Event>(4);
        let looping = tokio::spawn(Arc::clone(&relay).run(bus));
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!looping.is_finished());
        assert!(!relay.is_subscribed());
        looping.abort();
    }
}
