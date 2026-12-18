//! The WebSocket connections a replica holds, per user (several tabs and devices at once), and the
//! delivery of a frame to all of them (extracted from the Message module, MAIR-1395).

use dashmap::DashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::Notify;

pub type SignalSender = tokio::sync::mpsc::Sender<Result<actix_web::web::Bytes, String>>;

/// Identifies one real-time connection of a user (a user may have several open at once).
pub type ConnectionId = u64;

/// Open WebSocket connections kept per user (tabs, devices).
/// Opening one more closes the oldest.
pub const MAX_CONNECTIONS_PER_USER: usize = 5;

static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

/// One open WebSocket connection. `close` ends it when it is notified: the socket is closed with
/// `4008` (eviction), or with `1013` when `overflowed` is set (its send buffer was full). Expired or
/// revoked tokens are handled by the connection's own supervisor.
#[derive(Clone)]
pub struct Connection {
    pub id: ConnectionId,
    pub sender: SignalSender,
    pub close: Arc<Notify>,
    /// Set before `close` is notified when a signal did not fit in the send buffer.
    pub overflowed: Arc<AtomicBool>,
}

/// What [`Registry::deliver`] did with a signal for one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The frame is queued on the connection's channel.
    Queued,
    /// The buffer was full: the connection is told to close with `1013` so that its
    /// client reconnects and reads since its cursors instead of missing the signal silently.
    Overflowed,
    /// The channel was closed: the dead connection is removed.
    Removed,
}

/// The connections of one stream on this replica (each module keeps its own).
#[derive(Default)]
pub struct Registry {
    /// WebSocket connections of each online agent (one entry per open
    /// tab/device), oldest first.
    pub online_agents: DashMap<u64, Vec<Connection>>,
}

/// What owns a [`Registry`]: [`crate::socket::serve`] removes its connection from it at the end.
pub trait HasRegistry: Send + Sync + 'static {
    fn registry(&self) -> &Registry;

    /// Called when a connection is upgraded and at every ping that went out while it lives: a stream
    /// that shows who is online (the chats, MAIR-1483) records it here. Nothing by default.
    fn connection_alive<'a>(
        &'a self,
        _api_state: &'a mairie360_api_lib::state::AppState,
        _user_id: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>> {
        Box::pin(async {})
    }
}

impl HasRegistry for Registry {
    fn registry(&self) -> &Registry {
        self
    }
}

impl Registry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new connection for `user_id` without touching its other connections.
    pub fn register_connection(&self, user_id: u64, sender: SignalSender) -> ConnectionId {
        self.register(user_id, sender).id
    }

    /// Registers a new connection for `user_id`. Beyond [`MAX_CONNECTIONS_PER_USER`] the oldest
    /// connections of that user are removed and told to close.
    pub fn register(&self, user_id: u64, sender: SignalSender) -> Connection {
        let connection = Connection {
            id: NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed),
            sender,
            close: Arc::new(Notify::new()),
            overflowed: Arc::new(AtomicBool::new(false)),
        };
        let evicted: Vec<Connection> = {
            let mut connections = self.online_agents.entry(user_id).or_default();
            connections.push(connection.clone());
            let excess = connections.len().saturating_sub(MAX_CONNECTIONS_PER_USER);
            connections.drain(..excess).collect()
        };
        for old in evicted {
            // `notify_one` keeps a permit: the stream ends even if it is not polled yet.
            old.close.notify_one();
        }
        connection
    }

    /// Removes only the given connection; the user's entry disappears with its last connection.
    pub fn remove_connection(&self, user_id: u64, connection_id: ConnectionId) {
        self.online_agents
            .remove_if_mut(&user_id, |_, connections| {
                connections.retain(|connection| connection.id != connection_id);
                connections.is_empty()
            });
    }

    /// Snapshot of the live connections of `user_id`.
    pub fn connections_of(&self, user_id: u64) -> Vec<(ConnectionId, SignalSender)> {
        self.online_agents
            .get(&user_id)
            .map(|connections| {
                connections
                    .iter()
                    .map(|connection| (connection.id, connection.sender.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Pushes the serialized signal `payload` to every connection of `user_id` on this
    /// replica as one text frame, and reports what happened to each one.
    pub fn deliver(&self, user_id: u64, payload: &str) -> Vec<(ConnectionId, Delivery)> {
        let connections: Vec<Connection> = self
            .online_agents
            .get(&user_id)
            .map(|connections| connections.clone())
            .unwrap_or_default();
        connections
            .into_iter()
            .map(|connection| {
                let outcome =
                    match connection
                        .sender
                        .try_send(Ok(actix_web::web::Bytes::copy_from_slice(
                            payload.as_bytes(),
                        ))) {
                        Ok(()) => Delivery::Queued,
                        Err(TrySendError::Closed(_)) => {
                            self.remove_connection(user_id, connection.id);
                            Delivery::Removed
                        }
                        Err(TrySendError::Full(_)) => {
                            connection.overflowed.store(true, Ordering::Release);
                            connection.close.notify_one();
                            Delivery::Overflowed
                        }
                    };
                (connection.id, outcome)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel() -> (
        SignalSender,
        tokio::sync::mpsc::Receiver<Result<actix_web::web::Bytes, String>>,
    ) {
        tokio::sync::mpsc::channel(2)
    }

    #[test]
    fn a_registered_connection_receives_the_frames_of_its_user_only() {
        let registry = Registry::new();
        let (sender, mut frames) = channel();
        let id = registry.register_connection(7, sender);
        assert_eq!(registry.connections_of(7).len(), 1);
        assert!(registry.connections_of(8).is_empty());

        assert_eq!(registry.deliver(7, "{}"), vec![(id, Delivery::Queued)]);
        assert!(registry.deliver(8, "{}").is_empty());
        assert_eq!(frames.try_recv().unwrap().unwrap().as_ref(), b"{}");
    }

    #[test]
    fn a_full_buffer_overflows_the_connection_and_a_closed_one_is_removed() {
        let registry = Registry::new();
        let (sender, frames) = channel();
        let connection = registry.register(1, sender);
        assert_eq!(registry.deliver(1, "a")[0].1, Delivery::Queued);
        assert_eq!(registry.deliver(1, "b")[0].1, Delivery::Queued);
        assert_eq!(registry.deliver(1, "c")[0].1, Delivery::Overflowed);
        assert!(connection.overflowed.load(Ordering::Acquire));

        drop(frames);
        assert_eq!(registry.deliver(1, "d")[0].1, Delivery::Removed);
        assert!(registry.connections_of(1).is_empty());
    }

    #[test]
    fn the_oldest_connection_is_evicted_beyond_the_limit() {
        let registry = Registry::new();
        let first = {
            let (sender, _frames) = channel();
            registry.register(3, sender)
        };
        for _ in 0..MAX_CONNECTIONS_PER_USER {
            let (sender, _frames) = channel();
            registry.register(3, sender);
        }
        let connections = registry.connections_of(3);
        assert_eq!(connections.len(), MAX_CONNECTIONS_PER_USER);
        assert!(connections.iter().all(|(id, _)| *id != first.id));
    }

    #[test]
    fn the_entry_of_a_user_goes_with_its_last_connection() {
        let registry = Registry::new();
        let (a, _fa) = channel();
        let (b, _fb) = channel();
        let first = registry.register_connection(5, a);
        let second = registry.register_connection(5, b);
        registry.remove_connection(5, first);
        assert_eq!(registry.connections_of(5).len(), 1);
        registry.remove_connection(5, second);
        assert!(registry.online_agents.get(&5).is_none());
        assert!(std::ptr::eq(registry.registry(), &registry));
    }
}
