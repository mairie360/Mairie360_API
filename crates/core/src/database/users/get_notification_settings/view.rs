use crate::database::ids::id_to_sql;
use mairie360_api_lib::database::db_interface::{ApiRequestDto, QueryParam};
use serde::{Deserialize, Serialize};
use std::fmt::Display;
use utoipa::ToSchema;

/// Notification settings of a user, per channel and per module. Every field is nullable: `null`
/// means "use the application default", and a user who never saved a setting gets every field
/// `null`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
pub struct UserNotificationSettings {
    #[schema(example = true)]
    pub email: Option<bool>,
    #[schema(example = false)]
    pub push: Option<bool>,
    #[schema(example = true)]
    pub desktop: Option<bool>,
    #[schema(example = true)]
    pub messages: Option<bool>,
    #[schema(example = true)]
    pub projects: Option<bool>,
    #[schema(example = false)]
    pub calendar: Option<bool>,
    /// Notification type "system updates" (MAIR-823).
    #[schema(example = true)]
    pub system_updates: Option<bool>,
    /// E-mail sent to the account at every new sign-in (MAIR-823). `null` = off.
    #[schema(example = false)]
    pub login_alerts: Option<bool>,
    /// Reminders of mandatory trainings (MAIR-1396). `null` = on.
    #[schema(example = true)]
    pub training: Option<bool>,
    /// How the notifications are e-mailed (MAIR-1397): one e-mail each, or a digest every hour or
    /// every day. `null` = `immediate`.
    #[schema(example = "daily")]
    pub email_frequency: Option<EmailFrequency>,
}

/// How the notifications of an agent are e-mailed (`user_notification_settings.email_frequency`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum EmailFrequency {
    /// One e-mail per notification.
    Immediate,
    /// One digest an hour of the notifications not consumed meanwhile.
    Hourly,
    /// One digest a day of the notifications not consumed meanwhile.
    Daily,
}

impl EmailFrequency {
    /// The value stored in the database.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Immediate => "immediate",
            Self::Hourly => "hourly",
            Self::Daily => "daily",
        }
    }
}

/// Reads the notification settings of a user: always one row, every field `null` when none is
/// saved.
#[derive(Debug, Deserialize)]
pub struct GetNotificationSettingsQueryView {
    user_id: u64,
    params: Vec<QueryParam>,
}

impl GetNotificationSettingsQueryView {
    #[must_use]
    pub fn new(user_id: u64) -> Self {
        Self {
            user_id,
            params: vec![QueryParam::I32(id_to_sql(user_id))],
        }
    }
}

impl ApiRequestDto for GetNotificationSettingsQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT to_jsonb(t) FROM ( \
         SELECT p.email, p.push, p.desktop, p.messages, p.projects, p.calendar, p.system_updates, p.login_alerts, p.training, p.email_frequency \
         FROM (SELECT $1::int AS user_id) u \
         LEFT JOIN user_notification_settings p ON p.user_id = u.user_id \
         ) t"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for GetNotificationSettingsQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "GetNotificationSettingsQueryView: user_id = {}",
            self.user_id
        )
    }
}
