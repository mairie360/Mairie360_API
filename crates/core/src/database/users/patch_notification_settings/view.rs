use crate::database::ids::id_to_sql;
use crate::database::users::get_notification_settings::EmailFrequency;
use crate::database::users::nullable_patch::{push_bool, push_text};
use mairie360_api_lib::database::db_interface::{ApiRequestDto, QueryParam};
use std::fmt::Display;

/// Fields of a notification settings update. Outer `None`: keep the stored value; `Some(None)`:
/// reset it to the default (`NULL`); `Some(Some(v))`: store `v`.
#[allow(clippy::option_option)]
#[derive(Debug, Clone, Copy, Default)]
pub struct NotificationSettingsPatch {
    pub email: Option<Option<bool>>,
    pub push: Option<Option<bool>>,
    pub desktop: Option<Option<bool>>,
    pub messages: Option<Option<bool>>,
    pub projects: Option<Option<bool>>,
    pub calendar: Option<Option<bool>>,
    pub system_updates: Option<Option<bool>>,
    pub login_alerts: Option<Option<bool>>,
    pub training: Option<Option<bool>>,
    pub email_frequency: Option<Option<EmailFrequency>>,
}

/// Creates or partially updates the notification settings row of a user and returns the stored
/// state.
#[derive(Debug, serde::Deserialize)]
pub struct PatchNotificationSettingsQueryView {
    user_id: u64,
    params: Vec<QueryParam>,
}

impl PatchNotificationSettingsQueryView {
    #[must_use]
    pub fn new(user_id: u64, patch: NotificationSettingsPatch) -> Self {
        let mut params = vec![QueryParam::I32(id_to_sql(user_id))];
        for field in [
            patch.email,
            patch.push,
            patch.desktop,
            patch.messages,
            patch.projects,
            patch.calendar,
            patch.system_updates,
            patch.login_alerts,
            patch.training,
        ] {
            push_bool(&mut params, field);
        }
        push_text(
            &mut params,
            patch
                .email_frequency
                .map(|frequency| frequency.map(EmailFrequency::as_str)),
        );
        Self { user_id, params }
    }
}

impl ApiRequestDto for PatchNotificationSettingsQueryView {
    fn query_sql(&self) -> &'static str {
        "WITH t AS ( \
         INSERT INTO user_notification_settings (user_id, email, push, desktop, messages, projects, calendar, system_updates, login_alerts, training, email_frequency) \
         VALUES ($1, CASE WHEN $2 AND NOT $3 THEN $4::boolean END, CASE WHEN $5 AND NOT $6 THEN $7::boolean END, CASE WHEN $8 AND NOT $9 THEN $10::boolean END, CASE WHEN $11 AND NOT $12 THEN $13::boolean END, CASE WHEN $14 AND NOT $15 THEN $16::boolean END, CASE WHEN $17 AND NOT $18 THEN $19::boolean END, CASE WHEN $20 AND NOT $21 THEN $22::boolean END, CASE WHEN $23 AND NOT $24 THEN $25::boolean END, CASE WHEN $26 AND NOT $27 THEN $28::boolean END, CASE WHEN $29 AND NOT $30 THEN $31::text END) \
         ON CONFLICT (user_id) DO UPDATE SET \
         email = CASE WHEN $2 THEN EXCLUDED.email ELSE user_notification_settings.email END, push = CASE WHEN $5 THEN EXCLUDED.push ELSE user_notification_settings.push END, desktop = CASE WHEN $8 THEN EXCLUDED.desktop ELSE user_notification_settings.desktop END, messages = CASE WHEN $11 THEN EXCLUDED.messages ELSE user_notification_settings.messages END, projects = CASE WHEN $14 THEN EXCLUDED.projects ELSE user_notification_settings.projects END, calendar = CASE WHEN $17 THEN EXCLUDED.calendar ELSE user_notification_settings.calendar END, system_updates = CASE WHEN $20 THEN EXCLUDED.system_updates ELSE user_notification_settings.system_updates END, login_alerts = CASE WHEN $23 THEN EXCLUDED.login_alerts ELSE user_notification_settings.login_alerts END, training = CASE WHEN $26 THEN EXCLUDED.training ELSE user_notification_settings.training END, email_frequency = CASE WHEN $29 THEN EXCLUDED.email_frequency ELSE user_notification_settings.email_frequency END \
         RETURNING email, push, desktop, messages, projects, calendar, system_updates, login_alerts, training, email_frequency \
         ) \
         SELECT to_jsonb(t) FROM t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for PatchNotificationSettingsQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PatchNotificationSettingsQueryView: user_id = {}",
            self.user_id
        )
    }
}
