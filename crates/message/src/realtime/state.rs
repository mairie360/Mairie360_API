use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::broadcast;
use utoipa::ToSchema;

use crate::realtime::relay::RedisRelay;

// The connection registry is the shared one of the `realtime_delivery` crate (MAIR-1395).
pub use realtime_delivery::registry::{
    Connection, ConnectionId, Delivery, Registry, SignalSender, MAX_CONNECTIONS_PER_USER,
};

/// What happened in a chat (MAIR-524). Serialized in `ChatEvent` on the Redis channel.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatEventKind {
    /// A message was posted (`NEW_MSG`). The default, so that an event published by a replica
    /// older than MAIR-524 (no `kind`) is still read as a new message.
    #[default]
    MessageCreated,
    /// The content of a message was edited (`MSG_EDITED`).
    MessageEdited,
    /// A message was deleted, it is now a tombstone (`MSG_DELETED`).
    MessageDeleted,
    /// The actor acknowledged the chat up to `message_id` (`CHAT_READ`), only signalled to the
    /// actor's own streams.
    ChatRead,
    /// The reactions of `message_id` changed (`MSG_REACTED`, MAIR-1155): members but the actor.
    MessageReacted,
    /// Members were added, removed or left (`MEMBERS_CHANGED`, MAIR-1155): every member, the actor
    /// included, plus the `recipients` (the removed member).
    MembersChanged,
    /// `message_id` mentions the `recipients` (`MENTIONED`, MAIR-1155): only them.
    Mentioned,
}

impl ChatEventKind {
    /// `type` of the `ChatSignal` frame pushed to the clients.
    pub fn signal_type(self) -> &'static str {
        match self {
            ChatEventKind::MessageCreated => "NEW_MSG",
            ChatEventKind::MessageEdited => "MSG_EDITED",
            ChatEventKind::MessageDeleted => "MSG_DELETED",
            ChatEventKind::ChatRead => "CHAT_READ",
            ChatEventKind::MessageReacted => "MSG_REACTED",
            ChatEventKind::MembersChanged => "MEMBERS_CHANGED",
            ChatEventKind::Mentioned => "MENTIONED",
        }
    }
}

/// What a write endpoint announces on the bus once its transaction is committed: something
/// happened in `chat_id`. It carries no content, the clients read the change with
/// `GET /api/v1/chats/{chat_id}/?since=`. Serialized as is on the Redis channel; the fields added by
/// MAIR-524 default when absent and are ignored by an older replica, so a rolling update keeps
/// working (an older replica signals any event as `NEW_MSG`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatEvent {
    pub chat_id: u64,
    /// Author of the change: the sender, the editor, the deleting user or the reader. Never
    /// signalled, except for `ChatRead`, which only the reader's own streams receive.
    pub sender_id: u64,
    #[serde(default)]
    pub kind: ChatEventKind,
    /// The message created, edited or deleted, or the last message acknowledged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<u64>,
    /// `ChatRead` only: messages still unread by the reader after the acknowledgement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread_count: Option<i32>,
    /// Users signalled besides the members (`MembersChanged`: the removed member), or instead of
    /// them (`Mentioned`: the members mentioned) (MAIR-1155).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipients: Vec<u64>,
}

impl ChatEvent {
    fn of(kind: ChatEventKind, chat_id: u64, sender_id: u64, message_id: Option<u64>) -> Self {
        Self {
            chat_id,
            sender_id,
            kind,
            message_id,
            unread_count: None,
            recipients: Vec::new(),
        }
    }

    /// `actor_id` added or removed a reaction of `message_id` of `chat_id`.
    pub fn message_reacted(chat_id: u64, actor_id: u64, message_id: u64) -> Self {
        Self::of(
            ChatEventKind::MessageReacted,
            chat_id,
            actor_id,
            Some(message_id),
        )
    }

    /// `actor_id` changed the members of `chat_id`; `removed` are signalled too.
    pub fn members_changed(chat_id: u64, actor_id: u64, removed: Vec<u64>) -> Self {
        Self {
            recipients: removed,
            ..Self::of(ChatEventKind::MembersChanged, chat_id, actor_id, None)
        }
    }

    /// `message_id` of `author_id` mentions `recipients` in `chat_id`.
    pub fn mentioned(chat_id: u64, author_id: u64, message_id: u64, recipients: Vec<u64>) -> Self {
        Self {
            recipients,
            ..Self::of(
                ChatEventKind::Mentioned,
                chat_id,
                author_id,
                Some(message_id),
            )
        }
    }

    /// `sender_id` posted `message_id` in `chat_id`.
    pub fn message_created(chat_id: u64, sender_id: u64, message_id: u64) -> Self {
        Self::of(
            ChatEventKind::MessageCreated,
            chat_id,
            sender_id,
            Some(message_id),
        )
    }

    /// `editor_id` edited `message_id` of `chat_id`.
    pub fn message_edited(chat_id: u64, editor_id: u64, message_id: u64) -> Self {
        Self::of(
            ChatEventKind::MessageEdited,
            chat_id,
            editor_id,
            Some(message_id),
        )
    }

    /// `deleted_by` deleted `message_id` of `chat_id` (its author, or an administrator).
    pub fn message_deleted(chat_id: u64, deleted_by: u64, message_id: u64) -> Self {
        Self::of(
            ChatEventKind::MessageDeleted,
            chat_id,
            deleted_by,
            Some(message_id),
        )
    }

    /// `reader_id` acknowledged `chat_id` up to `message_id`, `unread_count` messages remain.
    pub fn chat_read(chat_id: u64, reader_id: u64, message_id: u64, unread_count: i32) -> Self {
        Self {
            unread_count: Some(unread_count),
            ..Self::of(
                ChatEventKind::ChatRead,
                chat_id,
                reader_id,
                Some(message_id),
            )
        }
    }
}

/// The realtime state of the Message module: its connections (through [`Registry`], which it
/// dereferences to), the bus of this replica and the relay between replicas.
pub struct AppState {
    /// WebSocket connections of each online agent, see [`Registry`].
    pub registry: Registry,
    /// Events to fan out to the connections of this process (see `event_manager`).
    pub internal_bus: broadcast::Sender<ChatEvent>,
    /// Redis pub/sub relay sharing the events between replicas; `None` = this process only.
    pub relay: Option<Arc<RedisRelay>>,
}

impl AppState {
    pub fn new(internal_bus: broadcast::Sender<ChatEvent>, relay: Option<Arc<RedisRelay>>) -> Self {
        Self {
            registry: Registry::new(),
            internal_bus,
            relay,
        }
    }

    /// Announces `event` to every replica. Through Redis when the relay is up (each replica,
    /// this one included, gets it back from its subscription); straight on the local bus
    /// otherwise, so the members connected to this replica are still notified. A signal may be
    /// delivered twice while the relay reconnects: it only makes a client read once more.
    pub async fn publish(&self, event: ChatEvent) {
        let relayed = match &self.relay {
            Some(relay) => relay.publish(&event).await && relay.is_subscribed(),
            None => false,
        };
        if !relayed {
            // No receiver (listener not started yet) is not an error worth reporting.
            let _ = self.internal_bus.send(event);
        }
    }
}

impl std::ops::Deref for AppState {
    type Target = Registry;

    fn deref(&self) -> &Registry {
        &self.registry
    }
}

impl realtime_delivery::registry::HasRegistry for AppState {
    fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The agent has a socket open: online in the lists and the header of the chats (MAIR-1483).
    fn connection_alive<'a>(
        &'a self,
        api_state: &'a mairie360_api_lib::state::AppState,
        user_id: u64,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + 'a>> {
        Box::pin(crate::realtime::presence::mark_online(api_state, user_id))
    }
}

/// Signal pushed when a chat changes: one text frame of the WebSocket (MAIR-657).
#[derive(Debug, Serialize, ToSchema)]
pub struct ChatSignal {
    /// What happened, without the content:
    /// - `NEW_MSG`: a message was posted (signalled to the members but its author);
    /// - `MSG_EDITED`: a message was edited (members but the editor);
    /// - `MSG_DELETED`: a message was deleted (members but the deleting user);
    /// - `CHAT_READ`: the caller acknowledged the chat on another tab or device (only the caller's
    ///   own streams): update the unread badge with `unread_count`;
    /// - `MSG_REACTED`: the reactions of a message changed (members but the actor);
    /// - `MEMBERS_CHANGED`: members were added, removed or left (every member, the actor
    ///   included, and the removed member): read `GET /api/v1/chats/{chat_id}/users/` again;
    /// - `MENTIONED`: the message mentions the caller (sent with `NEW_MSG` or `MSG_EDITED`).
    ///
    /// For the three message signals, read the change with
    /// `GET /api/v1/chats/{chat_id}/?since=<cursor>`. Ignore an unknown value: new types may be added.
    #[schema(example = "NEW_MSG")]
    pub r#type: String,

    /// Id of the chat concerned, to read with `GET /api/v1/chats/{chat_id}/`.
    #[schema(example = 5)]
    pub chat_id: u64,

    /// The message posted, edited, deleted, reacted to or mentioning the caller, or the last
    /// message acknowledged by `CHAT_READ`. Absent from `MEMBERS_CHANGED`, and from a signal
    /// relayed by a replica older than MAIR-524.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = 118, nullable = false)]
    pub message_id: Option<u64>,

    /// `CHAT_READ` only (absent otherwise): messages of the chat still unread by the caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = 0, nullable = false)]
    pub unread_count: Option<i32>,
}

impl ChatSignal {
    /// The frame announcing `event` to the clients.
    pub fn from_event(event: &ChatEvent) -> Self {
        Self {
            r#type: event.kind.signal_type().to_string(),
            chat_id: event.chat_id,
            message_id: event.message_id,
            unread_count: event.unread_count,
        }
    }
}
