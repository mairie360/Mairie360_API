//! What a notification is: its type, what it points to, and what an action hands to [`crate::emit`].

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use utoipa::ToSchema;

/// The five types of the first version (MAIR-1392). Stored as the `type` column of
/// `notifications`, whose CHECK lists the same values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotificationType {
    /// Somebody mentioned the agent in a message (messaging).
    Mention,
    /// A task was assigned to the agent (projects).
    TaskAssigned,
    /// The agent was invited to an event (calendar).
    EventInvited,
    /// A mandatory course waits for the agent (e-learning).
    TrainingReminder,
    /// An unusual sign-in happened on the agent's account (security).
    LoginAlert,
}

impl NotificationType {
    /// Every type, in the order of the contract.
    pub const ALL: [NotificationType; 5] = [
        NotificationType::Mention,
        NotificationType::TaskAssigned,
        NotificationType::EventInvited,
        NotificationType::TrainingReminder,
        NotificationType::LoginAlert,
    ];

    /// The value stored in the `type` column.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            NotificationType::Mention => "mention",
            NotificationType::TaskAssigned => "task_assigned",
            NotificationType::EventInvited => "event_invited",
            NotificationType::TrainingReminder => "training_reminder",
            NotificationType::LoginAlert => "login_alert",
        }
    }

    /// The type stored as `value`, `None` for an unknown one.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The column of `user_notification_settings` that turns this type off, `None` for the
    /// security alerts, which an agent cannot turn off.
    #[must_use]
    pub const fn setting(self) -> Option<&'static str> {
        match self {
            NotificationType::Mention => Some("messages"),
            NotificationType::TaskAssigned => Some("projects"),
            NotificationType::EventInvited => Some("calendar"),
            NotificationType::TrainingReminder => Some("training"),
            NotificationType::LoginAlert => None,
        }
    }

    /// Whether a notification of this type may be sent by e-mail. The sign-in alerts are already
    /// e-mailed by the authentication API: a second e-mail would only repeat it.
    #[must_use]
    pub const fn emailed(self) -> bool {
        !matches!(self, NotificationType::LoginAlert)
    }
}

/// A notification an action causes, handed to [`crate::emit`] inside the action's transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct NotificationInput {
    /// The agent notified.
    pub recipient_id: u64,
    pub kind: NotificationType,
    /// The agent whose action causes it; `None` for the system. Never notified of their own
    /// action: [`crate::emit`] writes nothing when it is the recipient.
    pub actor_id: Option<u64>,
    /// What it points to (see the constructors): ids and a title, never a body.
    pub target: Value,
}

impl NotificationInput {
    /// `actor_id` mentioned `recipient_id` in message `message_id` of chat `chat_id`.
    #[must_use]
    pub fn mention(
        recipient_id: u64,
        actor_id: u64,
        chat_id: u64,
        message_id: u64,
        chat_title: Option<&str>,
    ) -> Self {
        let mut target = json!({ "kind": "message", "id": message_id, "chat_id": chat_id });
        if let Some(title) = chat_title.map(str::trim).filter(|title| !title.is_empty()) {
            target["title"] = json!(title);
        }
        Self {
            recipient_id,
            kind: NotificationType::Mention,
            actor_id: Some(actor_id),
            target,
        }
    }

    /// `actor_id` assigned task `task_id` of project `project_id` to `recipient_id`.
    #[must_use]
    pub fn task_assigned(
        recipient_id: u64,
        actor_id: u64,
        project_id: u64,
        task_id: u64,
        title: &str,
    ) -> Self {
        Self {
            recipient_id,
            kind: NotificationType::TaskAssigned,
            actor_id: Some(actor_id),
            target: json!({ "kind": "task", "id": task_id, "project_id": project_id, "title": title }),
        }
    }

    /// `actor_id` invited `recipient_id` to event `event_id`, which starts on `date` (`YYYY-MM-DD`,
    /// the day of the calendar the link opens).
    #[must_use]
    pub fn event_invited(
        recipient_id: u64,
        actor_id: u64,
        event_id: u64,
        title: &str,
        date: &str,
    ) -> Self {
        Self {
            recipient_id,
            kind: NotificationType::EventInvited,
            actor_id: Some(actor_id),
            target: json!({ "kind": "event", "id": event_id, "title": title, "date": date }),
        }
    }

    /// `actor_id` reminded `recipient_id` of the mandatory course `course_id`.
    #[must_use]
    pub fn training_reminder(
        recipient_id: u64,
        actor_id: u64,
        course_id: u64,
        title: &str,
    ) -> Self {
        Self {
            recipient_id,
            kind: NotificationType::TrainingReminder,
            actor_id: Some(actor_id),
            target: json!({ "kind": "course", "id": course_id, "title": title }),
        }
    }
}

/// The page of the single front a notification opens, relative to its origin: the exact object
/// (task, message, event on its day, course, sessions of the account). `None` when the target lacks
/// what the link needs. The BFF builds the same links for the bell.
#[must_use]
pub fn link_path(target: &Value) -> Option<String> {
    let id = |key: &str| target.get(key).and_then(Value::as_u64);
    match target.get("kind").and_then(Value::as_str)? {
        "message" => Some(format!(
            "/messagerie?conversation={}&message={}",
            id("chat_id")?,
            id("id")?
        )),
        "task" => Some(format!(
            "/projets?project={}&task={}",
            id("project_id")?,
            id("id")?
        )),
        "event" => {
            let date = target.get("date").and_then(Value::as_str)?;
            let event_id = id("id")?;
            is_civil_date(date).then(|| format!("/calendrier?date={date}&event={event_id}"))
        }
        "course" => Some(format!("/e-learning?course={}", id("id")?)),
        "session" => Some("/parametres?tab=sessions".to_string()),
        _ => None,
    }
}

/// The sentence that tells the agent what happened, in French like the interface: the e-mails and
/// the digest. The bell builds its own (BFF).
#[must_use]
pub fn label(kind: NotificationType, actor: Option<&NotificationActor>, target: &Value) -> String {
    let who = actor.map_or_else(
        || "Quelqu’un".to_string(),
        |actor| {
            format!("{} {}", actor.first_name, actor.last_name)
                .trim()
                .to_string()
        },
    );
    let title = target
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let quoted = if title.is_empty() {
        String::new()
    } else {
        format!(" « {title} »")
    };
    match kind {
        NotificationType::Mention if title.is_empty() => {
            format!("{who} vous a mentionné dans une conversation")
        }
        NotificationType::Mention => format!("{who} vous a mentionné dans{quoted}"),
        NotificationType::TaskAssigned => format!("{who} vous a assigné la tâche{quoted}"),
        NotificationType::EventInvited => format!("{who} vous a invité à l’événement{quoted}"),
        NotificationType::TrainingReminder => {
            format!("Rappel : la formation obligatoire{quoted} vous attend")
        }
        NotificationType::LoginAlert => "Activité inhabituelle sur votre compte".to_string(),
    }
}

/// `YYYY-MM-DD`, so that a stored date is never copied into a link unchecked.
fn is_civil_date(date: &str) -> bool {
    date.len() == 10
        && date.char_indices().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// The agent whose action caused a notification, read when the notification is listed (never a
/// copy kept on the row: an erased agent disappears from it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NotificationActor {
    #[schema(example = 7)]
    pub id: u64,
    #[schema(example = "Marie")]
    pub first_name: String,
    #[schema(example = "Dupont")]
    pub last_name: String,
}

/// One notification of the signed-in agent, as listed and as pushed on the stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Notification {
    /// Id to consume it with `DELETE /api/v1/notifications/{notification_id}/`.
    #[schema(example = 128)]
    pub id: u64,
    #[schema(example = "task_assigned")]
    pub r#type: NotificationType,
    /// Who caused it; `null` for a security alert or once that agent is erased.
    pub actor: Option<NotificationActor>,
    /// What it points to. `kind` is `message` (`id`, `chat_id`, optional `title` of the chat),
    /// `task` (`id`, `project_id`, `title`), `event` (`id`, `title`, `date` `YYYY-MM-DD`), `course`
    /// (`id`, `title`) or `session` (`alert_id`, `level` `certain` | `possible`). Ignore an unknown
    /// `kind` or field: new ones may be added.
    #[schema(value_type = Object, example = json!({ "kind": "task", "id": 9, "project_id": 3, "title": "Prepare the council meeting" }))]
    pub target: Value,
    /// When it was written (RFC 3339, UTC).
    #[schema(example = "2026-12-17T09:30:00.123456+00:00")]
    pub created_at: String,
}

/// A notification as written by [`crate::emit`]: the listed fields plus its recipient, who the
/// stream delivers it to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredNotification {
    pub recipient_id: u64,
    #[serde(flatten)]
    pub notification: Notification,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_type_round_trips_and_only_the_security_alert_has_no_setting() {
        for kind in NotificationType::ALL {
            assert_eq!(NotificationType::parse(kind.as_str()), Some(kind));
            assert_eq!(
                serde_json::to_value(kind).unwrap(),
                serde_json::json!(kind.as_str())
            );
            assert_eq!(
                kind.setting().is_none(),
                kind == NotificationType::LoginAlert
            );
            assert_eq!(kind.emailed(), kind != NotificationType::LoginAlert);
        }
        assert_eq!(NotificationType::parse("newsletter"), None);
    }

    #[test]
    fn every_type_has_its_sentence() {
        let marie = NotificationActor {
            id: 7,
            first_name: "Marie".into(),
            last_name: "Dupont".into(),
        };
        let input = NotificationInput::task_assigned(2, 7, 4, 9, "Budget");
        assert_eq!(
            label(input.kind, Some(&marie), &input.target),
            "Marie Dupont vous a assigné la tâche « Budget »"
        );
        let input = NotificationInput::mention(2, 7, 5, 118, None);
        assert_eq!(
            label(input.kind, None, &input.target),
            "Quelqu’un vous a mentionné dans une conversation"
        );
        let input = NotificationInput::training_reminder(2, 7, 11, "RGPD");
        assert_eq!(
            label(input.kind, Some(&marie), &input.target),
            "Rappel : la formation obligatoire « RGPD » vous attend"
        );
        assert_eq!(
            label(
                NotificationType::LoginAlert,
                None,
                &json!({ "kind": "session" })
            ),
            "Activité inhabituelle sur votre compte"
        );
    }

    #[test]
    fn every_target_links_to_its_exact_object() {
        let link = |target: Value| link_path(&target);
        assert_eq!(
            link(NotificationInput::mention(2, 3, 5, 118, None).target).as_deref(),
            Some("/messagerie?conversation=5&message=118")
        );
        assert_eq!(
            link(NotificationInput::task_assigned(2, 3, 4, 9, "B").target).as_deref(),
            Some("/projets?project=4&task=9")
        );
        assert_eq!(
            link(NotificationInput::event_invited(2, 3, 7, "R", "2026-12-18").target).as_deref(),
            Some("/calendrier?date=2026-12-18&event=7")
        );
        assert_eq!(
            link(NotificationInput::training_reminder(2, 3, 11, "R").target).as_deref(),
            Some("/e-learning?course=11")
        );
        assert_eq!(
            link(json!({ "kind": "session", "alert_id": 4, "level": "certain" })).as_deref(),
            Some("/parametres?tab=sessions")
        );
        assert_eq!(
            link(json!({ "kind": "event", "id": 7, "date": "18/12/2026" })),
            None
        );
        assert_eq!(link(json!({ "kind": "task", "id": 9 })), None);
        assert_eq!(link(json!({ "kind": "newsletter", "id": 1 })), None);
    }

    #[test]
    fn the_targets_carry_ids_and_titles_never_a_body() {
        let mention = NotificationInput::mention(2, 3, 5, 118, Some("  Conseil  "));
        assert_eq!(
            mention.target,
            json!({ "kind": "message", "id": 118, "chat_id": 5, "title": "Conseil" })
        );
        assert_eq!(
            NotificationInput::mention(2, 3, 5, 118, Some(" ")).target,
            json!({ "kind": "message", "id": 118, "chat_id": 5 })
        );
        assert_eq!(
            NotificationInput::task_assigned(2, 3, 4, 9, "Budget").target,
            json!({ "kind": "task", "id": 9, "project_id": 4, "title": "Budget" })
        );
        assert_eq!(
            NotificationInput::event_invited(2, 3, 7, "Réunion", "2026-12-18").target,
            json!({ "kind": "event", "id": 7, "title": "Réunion", "date": "2026-12-18" })
        );
        assert_eq!(
            NotificationInput::training_reminder(2, 3, 11, "RGPD").target,
            json!({ "kind": "course", "id": 11, "title": "RGPD" })
        );
    }
}
