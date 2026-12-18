//! `emit`: how an action of another module notifies an agent (MAIR-1394).
//!
//! The action calls [`emit`] inside its own transaction, so that a rolled back action leaves no
//! notification behind, and hands what it returns to [`crate::hub::NotificationHub::publish`] once
//! the transaction is committed, so that no agent is told about something that did not happen:
//!
//! ```ignore
//! let mut tx = state.get_smart_db().begin().await?;
//! // ... the action ...
//! let emitted = notification::emit(&mut tx, &NotificationInput::task_assigned(..)).await?;
//! tx.commit().await?;
//! notification::publish(notifier.as_deref(), emitted).await;
//! ```
//!
//! Every action that notifies goes through `emit`: a test per type checks that the action writes
//! exactly one notification for the right agent.

use mairie360_api_lib::error::ApiLibError;
use mairie360_api_lib::smart_db::SmartTransaction;

use crate::database::InsertNotificationQueryView;
use crate::hub::NotificationHub;
use crate::model::{NotificationInput, StoredNotification};

/// Notifications written in a transaction, to publish once it is committed. Dropping it without
/// publishing only delays them: the agent finds them in the list and the unread count.
#[must_use = "publish the notifications once the transaction is committed"]
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Emitted {
    pub notifications: Vec<StoredNotification>,
}

impl Emitted {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.notifications.is_empty()
    }

    /// The notifications of `self` then those of `other`.
    pub fn extend(&mut self, other: Emitted) {
        self.notifications.extend(other.notifications);
    }

    /// The agents notified.
    #[must_use]
    pub fn recipients(&self) -> Vec<u64> {
        self.notifications
            .iter()
            .map(|stored| stored.recipient_id)
            .collect()
    }
}

/// Writes the notification `input` in `tx`. Nothing is written when its recipient does not get it:
/// the author of the action itself, an archived or suspended account, or a type the recipient
/// turned off in their settings.
///
/// # Errors
///
/// The database error of the insert: the caller fails its action with it (the transaction is
/// rolled back), as for any other write of the action.
pub async fn emit(
    tx: &mut SmartTransaction,
    input: &NotificationInput,
) -> Result<Emitted, ApiLibError> {
    if input.actor_id == Some(input.recipient_id) {
        return Ok(Emitted::default());
    }
    let notifications = tx
        .fetch_all::<StoredNotification, _>(&InsertNotificationQueryView::new(input))
        .await?;
    Ok(Emitted { notifications })
}

/// [`emit`] for each of `inputs`, in order.
///
/// # Errors
///
/// The first database error, as [`emit`].
pub async fn emit_all(
    tx: &mut SmartTransaction,
    inputs: &[NotificationInput],
) -> Result<Emitted, ApiLibError> {
    let mut emitted = Emitted::default();
    for input in inputs {
        emitted.extend(emit(tx, input).await?);
    }
    Ok(emitted)
}

/// Pushes `emitted` on the stream of its recipients, once the transaction that wrote them is
/// committed. Without a hub (an application that does not run the module) nothing is pushed: the
/// agents still find them in the list.
pub async fn publish(hub: Option<&NotificationHub>, emitted: Emitted) {
    if let Some(hub) = hub {
        hub.publish(emitted).await;
    }
}
