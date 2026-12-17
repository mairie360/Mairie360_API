//! The background work of the module: the purge of the notifications and the notifications of the
//! sign-in alerts.

use std::sync::Arc;
use std::time::Duration;

use mairie360_api_lib::env_manager::get_env_var;
use mairie360_api_lib::smart_db::SmartDatabase;

use crate::database::{LoginAlertNotificationsQueryView, PurgeNotificationsQueryView};
use crate::emit::Emitted;
use crate::hub::NotificationHub;
use crate::model::StoredNotification;

/// Seconds between two purges (1 hour).
const PURGE_INTERVAL: Duration = Duration::from_secs(3600);
/// Seconds between two reads of the sign-in alerts (15 by default).
pub const ALERT_INTERVAL: &str = "NOTIFICATION_ALERT_INTERVAL_SECONDS";

/// Deletes the read notifications and those past 90 days; returns how many.
pub async fn purge(smart_db: &SmartDatabase) -> i64 {
    match smart_db
        .fetch_scalar::<i64, _>(&PurgeNotificationsQueryView::default())
        .await
    {
        Ok(deleted) => deleted,
        Err(e) => {
            tracing::warn!("Notifications: purge failed: {e}");
            0
        }
    }
}

/// Turns the sign-in alerts not yet notified into notifications and pushes them. The alerts are
/// written by the JWT check of any API (`report_suspicious_session_use`): this module reads them
/// instead of being called. Returns the notifications written by this call.
pub async fn notify_login_alerts(smart_db: &SmartDatabase, hub: Option<&NotificationHub>) -> usize {
    let written: Vec<StoredNotification> = match smart_db
        .fetch_all(&LoginAlertNotificationsQueryView::default())
        .await
    {
        Ok(written) => written,
        Err(e) => {
            tracing::warn!("Notifications: sign-in alerts unreadable: {e}");
            return 0;
        }
    };
    let count = written.len();
    if let Some(hub) = hub {
        hub.publish(Emitted {
            notifications: written,
        })
        .await;
    }
    count
}

/// Runs the purge every hour and the sign-in alerts every `NOTIFICATION_ALERT_INTERVAL_SECONDS`.
pub fn spawn(smart_db: SmartDatabase, hub: Arc<NotificationHub>) {
    let purge_db = smart_db.clone();
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(PURGE_INTERVAL);
        loop {
            ticks.tick().await;
            let deleted = purge(&purge_db).await;
            if deleted > 0 {
                tracing::info!(deleted, "Notifications purged");
            }
        }
    });
    let interval = get_env_var(ALERT_INTERVAL)
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .unwrap_or(15);
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(Duration::from_secs(interval));
        loop {
            ticks.tick().await;
            notify_login_alerts(&smart_db, Some(&hub)).await;
        }
    });
}
