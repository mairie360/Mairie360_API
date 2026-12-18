//! The query views of the module, all on `notifications` (Database MAIR-1393). Every SQL returns one
//! JSON column per row (`mairie360_api_lib`), shaped like the views of `model`.

use mairie360_api_lib::database::db_interface::{
    id_to_sql, id_to_sql_i64, ApiRequestDto, QueryParam,
};
use serde::{Deserialize, Serialize};
use std::fmt::Display;

use crate::model::{NotificationActor, NotificationInput};

/// The JSON of one notification as the API lists it, from the row `n` and its actor `a`.
macro_rules! notification_json {
    () => {
        "jsonb_build_object('id', n.id, 'type', n.type, \
         'actor', CASE WHEN a.id IS NULL THEN NULL ELSE \
         jsonb_build_object('id', a.id, 'first_name', a.first_name, 'last_name', a.last_name) END, \
         'target', n.target, 'created_at', n.created_at)"
    };
}

/// Writes the notification `input` in the caller's transaction, unless the recipient does not get
/// it: an archived or suspended account, the author of the action itself, or a type the recipient
/// turned off (`user_notification_settings`, `NULL` or no row = on). Its e-mail is `pending` when
/// the recipient keeps the e-mails on and the type is e-mailed, `none` otherwise. Returns the row
/// written (`StoredNotification`), none when it was not written.
#[derive(Debug, Deserialize)]
pub struct InsertNotificationQueryView {
    recipient_id: u64,
    params: Vec<QueryParam>,
}

impl InsertNotificationQueryView {
    #[must_use]
    pub fn new(input: &NotificationInput) -> Self {
        Self {
            recipient_id: input.recipient_id,
            params: vec![
                QueryParam::I32(id_to_sql(input.recipient_id)),
                QueryParam::Text(input.kind.as_str().to_string()),
                QueryParam::OptionI32(input.actor_id.map(id_to_sql)),
                QueryParam::Text(input.target.to_string()),
                QueryParam::Bool(input.kind.emailed()),
            ],
        }
    }
}

impl ApiRequestDto for InsertNotificationQueryView {
    fn query_sql(&self) -> &'static str {
        concat!(
            "WITH settings AS ( \
               SELECT s.email, s.messages, s.projects, s.calendar, s.training \
               FROM (SELECT 1) one LEFT JOIN user_notification_settings s ON s.user_id = $1 \
             ), n AS ( \
               INSERT INTO notifications (recipient_id, type, actor_id, target, email_status) \
               SELECT u.id, $2::text, $3::int, $4::jsonb, \
                      CASE WHEN $5::boolean AND coalesce(st.email, TRUE) THEN 'pending' ELSE 'none' END \
               FROM users u CROSS JOIN settings st \
               WHERE u.id = $1 AND u.is_archived IS NOT TRUE AND u.status <> 'suspended' \
                 AND ($3::int IS NULL OR $3::int <> $1) \
                 AND CASE $2::text \
                       WHEN 'mention' THEN coalesce(st.messages, TRUE) \
                       WHEN 'task_assigned' THEN coalesce(st.projects, TRUE) \
                       WHEN 'event_invited' THEN coalesce(st.calendar, TRUE) \
                       WHEN 'training_reminder' THEN coalesce(st.training, TRUE) \
                       ELSE TRUE END \
               RETURNING * \
             ) \
             SELECT ",
            notification_json!(),
            " || jsonb_build_object('recipient_id', n.recipient_id) \
             FROM n LEFT JOIN users a ON a.id = n.actor_id"
        )
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for InsertNotificationQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "InsertNotificationQueryView: recipient_id = {}",
            self.recipient_id
        )
    }
}

/// One page of the notifications of `user_id`, newest first, older than the notification `before`
/// when given; one row more than `limit`, which tells whether a next page exists.
#[derive(Debug, Deserialize)]
pub struct ListNotificationsQueryView {
    user_id: u64,
    params: Vec<QueryParam>,
}

impl ListNotificationsQueryView {
    #[must_use]
    pub fn new(user_id: u64, before: Option<u64>, limit: u32) -> Self {
        Self {
            user_id,
            params: vec![
                QueryParam::I32(id_to_sql(user_id)),
                QueryParam::I64(before.map_or(i64::MAX, id_to_sql_i64)),
                QueryParam::I64(i64::from(limit) + 1),
            ],
        }
    }
}

impl ApiRequestDto for ListNotificationsQueryView {
    fn query_sql(&self) -> &'static str {
        concat!(
            "SELECT ",
            notification_json!(),
            " FROM notifications n LEFT JOIN users a ON a.id = n.actor_id \
             WHERE n.recipient_id = $1 AND n.id < $2 \
             ORDER BY n.id DESC LIMIT $3"
        )
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for ListNotificationsQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ListNotificationsQueryView: user_id = {}", self.user_id)
    }
}

/// How many notifications `user_id` has not consumed (nor read).
#[derive(Debug, Deserialize)]
pub struct UnreadCountQueryView {
    user_id: u64,
    params: Vec<QueryParam>,
}

impl UnreadCountQueryView {
    #[must_use]
    pub fn new(user_id: u64) -> Self {
        Self {
            user_id,
            params: vec![QueryParam::I32(id_to_sql(user_id))],
        }
    }
}

impl ApiRequestDto for UnreadCountQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT count(*) FROM notifications WHERE recipient_id = $1 AND read_at IS NULL"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for UnreadCountQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "UnreadCountQueryView: user_id = {}", self.user_id)
    }
}

/// Consumes (deletes) the notification `notification_id` of `user_id`, or every notification of
/// `user_id` without one. Returns the number of notifications consumed: a notification of another
/// agent is never touched.
#[derive(Debug, Deserialize)]
pub struct ConsumeNotificationsQueryView {
    user_id: u64,
    params: Vec<QueryParam>,
}

impl ConsumeNotificationsQueryView {
    #[must_use]
    pub fn one(user_id: u64, notification_id: u64) -> Self {
        Self {
            user_id,
            params: vec![
                QueryParam::I32(id_to_sql(user_id)),
                QueryParam::I64(id_to_sql_i64(notification_id)),
            ],
        }
    }

    #[must_use]
    pub fn all(user_id: u64) -> Self {
        Self {
            user_id,
            params: vec![QueryParam::I32(id_to_sql(user_id)), QueryParam::I64(0)],
        }
    }
}

impl ApiRequestDto for ConsumeNotificationsQueryView {
    fn query_sql(&self) -> &'static str {
        "WITH consumed AS ( \
           DELETE FROM notifications WHERE recipient_id = $1 AND ($2 = 0 OR id = $2) RETURNING 1 \
         ) SELECT count(*) FROM consumed"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for ConsumeNotificationsQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ConsumeNotificationsQueryView: user_id = {}",
            self.user_id
        )
    }
}

/// Deletes the read notifications and those past 90 days (`fn_purge_notifications()`), returns how
/// many.
#[derive(Debug, Default, Deserialize)]
pub struct PurgeNotificationsQueryView {
    params: Vec<QueryParam>,
}

impl ApiRequestDto for PurgeNotificationsQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT fn_purge_notifications()"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for PurgeNotificationsQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PurgeNotificationsQueryView")
    }
}

/// Turns the sign-in alerts of the last day an agent has not acknowledged into notifications
/// (`login_alert`, no actor, no e-mail: the authentication API e-mails the alert itself). One
/// alert gives one notification whichever instance writes it first (`uq_notifications_login_alert`):
/// the rows returned are the ones this call wrote, to push on the stream.
#[derive(Debug, Default, Deserialize)]
pub struct LoginAlertNotificationsQueryView {
    params: Vec<QueryParam>,
}

impl ApiRequestDto for LoginAlertNotificationsQueryView {
    fn query_sql(&self) -> &'static str {
        concat!(
            "WITH n AS ( \
               INSERT INTO notifications (recipient_id, type, target, email_status, created_at) \
               SELECT al.user_id, 'login_alert', \
                      jsonb_build_object('kind', 'session', 'alert_id', al.id, 'level', al.level), \
                      'none', al.created_at \
               FROM session_security_alerts al JOIN users u ON u.id = al.user_id \
               WHERE al.acknowledged_at IS NULL AND al.created_at > now() - interval '1 day' \
                 AND u.is_archived IS NOT TRUE \
                 AND NOT EXISTS (SELECT 1 FROM notifications x WHERE x.type = 'login_alert' \
                                 AND x.recipient_id = al.user_id \
                                 AND x.target ->> 'alert_id' = al.id::text) \
               ORDER BY al.id \
               ON CONFLICT (recipient_id, (target ->> 'alert_id')) WHERE type = 'login_alert' DO NOTHING \
               RETURNING * \
             ) \
             SELECT ",
            notification_json!(),
            " || jsonb_build_object('recipient_id', n.recipient_id) \
             FROM n LEFT JOIN users a ON a.id = n.actor_id"
        )
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for LoginAlertNotificationsQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LoginAlertNotificationsQueryView")
    }
}

/// A notification whose e-mail is due, claimed by [`ClaimEmailsQueryView`]: what the e-mail
/// needs, its recipient's address and whether they still want it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedEmail {
    pub id: u64,
    pub recipient_id: u64,
    pub r#type: String,
    pub actor: Option<NotificationActor>,
    pub target: serde_json::Value,
    pub attempts: i32,
    pub email: String,
    pub first_name: String,
    /// The recipient still keeps the e-mails on and is an active account.
    pub email_on: bool,
}

/// Claims at most `limit` notifications (immediate) or the notifications of at most `limit`
/// recipients (digest, every pending row of those recipients, no row cap) whose e-mail is due and that no other instance is sending:
/// the `immediate` ones (the recipient's frequency, `NULL` = immediate), or every pending one of a
/// recipient on a digest whose oldest pending notification waited the digest's period (1 hour or
/// 1 day). A pending row that already used `max_attempts` attempts (the last outcome could not be
/// recorded) is left `failed` instead of being claimed. A claim counts one attempt and holds the row for `attempts` minutes (a lease, so that
/// another instance does not send it meanwhile, and the backoff of the retries).
#[derive(Debug, Deserialize)]
pub struct ClaimEmailsQueryView {
    digest: bool,
    params: Vec<QueryParam>,
}

impl ClaimEmailsQueryView {
    #[must_use]
    pub fn immediate(limit: u32, max_attempts: i32) -> Self {
        Self {
            digest: false,
            params: vec![
                QueryParam::I64(i64::from(limit)),
                QueryParam::Bool(false),
                QueryParam::I32(max_attempts),
            ],
        }
    }

    /// Every pending notification of at most `limit` recipients whose digest is due.
    #[must_use]
    pub fn digest(limit: u32, max_attempts: i32) -> Self {
        Self {
            digest: true,
            params: vec![
                QueryParam::I64(i64::from(limit)),
                QueryParam::Bool(true),
                QueryParam::I32(max_attempts),
            ],
        }
    }
}

impl ApiRequestDto for ClaimEmailsQueryView {
    fn query_sql(&self) -> &'static str {
        "WITH exhausted AS ( \
           UPDATE notifications SET email_status = 'failed' \
           WHERE email_status = 'pending' AND email_attempts >= $3 \
             AND email_last_attempt_at < now() - make_interval(mins => email_attempts) RETURNING id \
         ), digest_recipients AS ( \
           SELECT r.recipient_id FROM ( \
           SELECT q.recipient_id FROM notifications q \
           JOIN user_notification_settings s ON s.user_id = q.recipient_id \
           WHERE $2 AND q.email_status = 'pending' AND q.email_attempts < $3 AND s.email_frequency IN ('hourly', 'daily') \
           GROUP BY q.recipient_id, s.email_frequency \
           HAVING min(q.created_at) <= now() - CASE s.email_frequency \
                    WHEN 'hourly' THEN interval '1 hour' ELSE interval '1 day' END \
              AND coalesce(max(q.email_last_attempt_at), '-infinity') \
                  < now() - make_interval(mins => max(q.email_attempts)) \
           ORDER BY q.recipient_id LIMIT $1 \
           ) r WHERE pg_try_advisory_xact_lock(360, r.recipient_id) \
         ), due AS ( \
           SELECT q.id FROM notifications q \
           LEFT JOIN user_notification_settings s ON s.user_id = q.recipient_id \
           WHERE q.email_status = 'pending' AND q.email_attempts < $3 \
             AND CASE WHEN $2 THEN q.recipient_id IN (SELECT recipient_id FROM digest_recipients) \
                      ELSE coalesce(s.email_frequency, 'immediate') = 'immediate' \
                           AND (q.email_last_attempt_at IS NULL \
                                OR q.email_last_attempt_at < now() - make_interval(mins => q.email_attempts)) \
                 END \
           ORDER BY q.id LIMIT CASE WHEN $2 THEN NULL::bigint ELSE $1 END \
           FOR UPDATE OF q SKIP LOCKED \
         ), claimed AS ( \
           UPDATE notifications c SET email_attempts = c.email_attempts + 1, email_last_attempt_at = now() \
           FROM due WHERE c.id = due.id RETURNING c.* \
         ) \
         SELECT jsonb_build_object('id', n.id, 'recipient_id', n.recipient_id, 'type', n.type, \
           'actor', CASE WHEN a.id IS NULL THEN NULL ELSE \
             jsonb_build_object('id', a.id, 'first_name', a.first_name, 'last_name', a.last_name) END, \
           'target', n.target, 'attempts', n.email_attempts, 'email', u.email, 'first_name', u.first_name, \
           'email_on', coalesce(s.email, TRUE) AND u.is_archived IS NOT TRUE AND u.status <> 'suspended') \
         FROM claimed n JOIN users u ON u.id = n.recipient_id \
         LEFT JOIN user_notification_settings s ON s.user_id = n.recipient_id \
         LEFT JOIN users a ON a.id = n.actor_id \
         ORDER BY n.recipient_id, n.id"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for ClaimEmailsQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ClaimEmailsQueryView: digest = {}", self.digest)
    }
}

/// What happened to the e-mail of the claimed notifications `ids`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailOutcome {
    /// Resend accepted it.
    Sent,
    /// Resend refused it or could not be reached: retried until `max_attempts`, then `failed`.
    Refused { max_attempts: i32 },
    /// The recipient turned the e-mails off (or left) since: never sent.
    Dropped,
}

/// Records [`EmailOutcome`] on the notifications `ids`.
#[derive(Debug, Deserialize)]
pub struct RecordEmailQueryView {
    params: Vec<QueryParam>,
}

impl RecordEmailQueryView {
    #[must_use]
    pub fn new(ids: &[u64], outcome: EmailOutcome) -> Self {
        let ids = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        let (status, max_attempts) = match outcome {
            EmailOutcome::Sent => ("sent", 0),
            EmailOutcome::Refused { max_attempts } => ("refused", max_attempts),
            EmailOutcome::Dropped => ("none", 0),
        };
        Self {
            params: vec![
                QueryParam::Text(ids),
                QueryParam::Text(status.to_string()),
                QueryParam::I32(max_attempts),
            ],
        }
    }
}

impl ApiRequestDto for RecordEmailQueryView {
    fn query_sql(&self) -> &'static str {
        "UPDATE notifications SET \
           email_status = CASE $2 WHEN 'refused' THEN \
             CASE WHEN email_attempts >= $3 THEN 'failed' ELSE 'pending' END ELSE $2 END, \
           email_sent_at = CASE WHEN $2 = 'sent' THEN now() END \
         WHERE id = ANY (string_to_array($1, ',')::bigint[]) AND email_status = 'pending'"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for RecordEmailQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecordEmailQueryView")
    }
}
