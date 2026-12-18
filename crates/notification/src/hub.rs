//! The stream of the notifications (MAIR-1395): the WebSocket connections of each agent on this
//! replica, and the Redis relay that hands what one replica publishes to every replica.
//!
//! Publishing goes through Redis when the relay is up (each replica, this one included, gets it back
//! from its subscription and pushes it to the connections it holds), straight on the local bus
//! otherwise. A frame may be lost (a connection closed, Redis down): the client reads the list
//! again after every (re)connection, which is the source of truth.

use std::sync::Arc;

use mairie360_api_lib::smart_db::SmartDatabase;
use realtime_delivery::registry::{HasRegistry, Registry};
use realtime_delivery::relay::RedisRelay;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::{self, error::RecvError};
use utoipa::ToSchema;

use crate::database::UnreadCountQueryView;
use crate::emit::Emitted;
use crate::model::Notification;

/// Name of the channel of the notifications, under the key prefix of the role
/// (`<role>:notifications`, granted by the `&<role>:*` of the Redis ACL).
pub const CHANNEL: &str = "notifications";

/// What happened to the notifications of one agent, as carried between the replicas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotificationEvent {
    pub recipient_id: u64,
    /// The notification written; `None` when notifications were consumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification: Option<Notification>,
    /// Notifications the agent has not consumed yet, read after the change.
    pub unread_count: i64,
}

/// One text frame of the WebSocket of the notifications (JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct NotificationSignal {
    /// `NOTIFICATION`: a new notification, in `notification`; `UNREAD_COUNT`: notifications were
    /// consumed (on another tab or device too). Ignore an unknown value: new types may be added.
    #[schema(example = "NOTIFICATION")]
    pub r#type: String,
    /// The new notification, as `GET /api/v1/notifications/` lists it (`NOTIFICATION` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification: Option<Notification>,
    /// Notifications the agent has not consumed yet: the badge of the bell.
    #[schema(example = 3)]
    pub unread_count: i64,
}

impl NotificationSignal {
    #[must_use]
    pub fn from_event(event: &NotificationEvent) -> Self {
        Self {
            r#type: if event.notification.is_some() {
                "NOTIFICATION"
            } else {
                "UNREAD_COUNT"
            }
            .to_string(),
            notification: event.notification.clone(),
            unread_count: event.unread_count,
        }
    }
}

/// The realtime state of the module, shared by the workers of the replica.
pub struct NotificationHub {
    registry: Registry,
    bus: broadcast::Sender<NotificationEvent>,
    relay: Option<Arc<RedisRelay<NotificationEvent>>>,
    smart_db: SmartDatabase,
}

impl HasRegistry for NotificationHub {
    fn registry(&self) -> &Registry {
        &self.registry
    }
}

impl NotificationHub {
    /// The hub of this replica: the relay over `redis_url` (none without one, or when it does not
    /// parse: only the connections of this replica are then notified) and the listener that pushes
    /// what the bus receives to the connections. Call it inside the runtime.
    #[must_use]
    pub fn start(smart_db: SmartDatabase, redis_url: Option<&str>) -> Arc<Self> {
        let (bus, _) = broadcast::channel(256);
        let relay = redis_url.and_then(|url| RedisRelay::new(url, CHANNEL));
        if let Some(relay) = &relay {
            tokio::spawn(relay.clone().run(bus.clone()));
        }
        let hub = Arc::new(Self {
            registry: Registry::new(),
            bus,
            relay,
            smart_db,
        });
        tokio::spawn(listen(hub.clone()));
        hub
    }

    /// The connections registered on this replica.
    #[must_use]
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Whether the relay currently receives the channel (`false` without relay).
    #[must_use]
    pub fn is_relayed(&self) -> bool {
        self.relay
            .as_ref()
            .is_some_and(|relay| relay.is_subscribed())
    }

    /// Announces the notifications of `emitted`, already committed, to their recipients.
    pub async fn publish(&self, emitted: Emitted) {
        for stored in emitted.notifications {
            let unread_count = self.unread_count(stored.recipient_id).await;
            self.announce(NotificationEvent {
                recipient_id: stored.recipient_id,
                notification: Some(stored.notification),
                unread_count,
            })
            .await;
        }
    }

    /// Tells every connection of `user_id` that notifications were consumed.
    pub async fn consumed(&self, user_id: u64) {
        let unread_count = self.unread_count(user_id).await;
        self.announce(NotificationEvent {
            recipient_id: user_id,
            notification: None,
            unread_count,
        })
        .await;
    }

    async fn unread_count(&self, user_id: u64) -> i64 {
        match self
            .smart_db
            .fetch_scalar::<i64, _>(&UnreadCountQueryView::new(user_id))
            .await
        {
            Ok(count) => count,
            Err(e) => {
                tracing::warn!(user_id, "Notification stream: unread count unreadable: {e}");
                0
            }
        }
    }

    async fn announce(&self, event: NotificationEvent) {
        let relayed = match &self.relay {
            Some(relay) => relay.publish(&event).await && relay.is_subscribed(),
            None => false,
        };
        if !relayed {
            // No receiver (listener not started yet) is not an error worth reporting.
            let _ = self.bus.send(event);
        }
    }

    /// Pushes `event` to the connections of its recipient on this replica.
    pub fn deliver(&self, event: &NotificationEvent) {
        match serde_json::to_string(&NotificationSignal::from_event(event)) {
            Ok(frame) => {
                self.registry.deliver(event.recipient_id, &frame);
            }
            Err(e) => tracing::error!("Notification stream: frame not serialized: {e}"),
        }
    }
}

/// Consumes the bus of the replica until it closes. A lagging receiver only loses the frames it
/// missed (the clients read the list again on reconnection).
async fn listen(hub: Arc<NotificationHub>) {
    let mut rx = hub.bus.subscribe();
    loop {
        match rx.recv().await {
            Ok(event) => hub.deliver(&event),
            Err(RecvError::Lagged(skipped)) => {
                tracing::warn!("Notification stream lagged: {skipped} frame(s) dropped");
            }
            Err(RecvError::Closed) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NotificationType;

    #[test]
    fn a_new_notification_and_a_consumption_have_their_frame() {
        let notification = Notification {
            id: 4,
            r#type: NotificationType::Mention,
            actor: None,
            target: serde_json::json!({ "kind": "message", "id": 1, "chat_id": 2 }),
            created_at: "2026-12-17T09:30:00+00:00".into(),
        };
        let created = NotificationSignal::from_event(&NotificationEvent {
            recipient_id: 2,
            notification: Some(notification.clone()),
            unread_count: 3,
        });
        assert_eq!(created.r#type, "NOTIFICATION");
        assert_eq!(created.notification, Some(notification));
        let consumed = serde_json::to_value(NotificationSignal::from_event(&NotificationEvent {
            recipient_id: 2,
            notification: None,
            unread_count: 0,
        }))
        .unwrap();
        assert_eq!(
            consumed,
            serde_json::json!({ "type": "UNREAD_COUNT", "unread_count": 0 })
        );
    }
}
