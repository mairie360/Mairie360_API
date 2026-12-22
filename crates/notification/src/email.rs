//! The e-mails of the notifications (MAIR-1397): one per notification when the agent chose
//! `immediate` (the default), one digest per period when they chose `hourly` or `daily`.
//!
//! Every e-mail is a published Resend template filled in here (`notification-<type>`,
//! `notification-digest`), sent from `no-reply@<EMAIL_DOMAIN>`, with the link to the exact object in
//! the single front (`APP_PUBLIC_URL`). A notification consumed before its digest is sent is no
//! longer in it: consuming deletes it. A refused e-mail is retried with a growing pause, at most
//! [`MAX_ATTEMPTS`] times, then left `failed`; it never blocks the others.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use mairie360_api_lib::email::{EmailTemplate, ResendMailer, TemplateMailer};
use mairie360_api_lib::env_manager::get_env_var;
use mairie360_api_lib::smart_db::SmartDatabase;
use serde_json::{json, Value};

use crate::database::{ClaimEmailsQueryView, EmailOutcome, QueuedEmail, RecordEmailQueryView};
use crate::model::{label, link_path, NotificationType};

/// A refused e-mail is tried at most this many times, then left `failed`.
pub const MAX_ATTEMPTS: i32 = 5;
/// Claimed per query: one notification (or one digest recipient), sent right after. A claim holds
/// its row for at least one minute (`email_attempts` minutes), longer than the 20 s a send can take
/// ([`SEND_TIMEOUT`]), so no other instance can reclaim a row this one has yet to send.
const BATCH: u32 = 1;

/// E-mails of one kind (immediate, then digests) sent in one round before the next kind gets its turn.
const PHASE_SENDS: usize = 200;
/// Public URL of the single front, where the links of the e-mails lead.
pub const APP_PUBLIC_URL: &str = "APP_PUBLIC_URL";
/// Optional name of the town hall shown in the e-mails.
pub const MAIRIE_NAME: &str = "MAIRIE_NAME";
/// Seconds between two rounds of the mailer (30 by default).
pub const EMAIL_INTERVAL: &str = "NOTIFICATION_EMAIL_INTERVAL_SECONDS";

/// One e-mail of a notification or a digest: a Resend template and its variables.
#[derive(Debug, Clone, PartialEq)]
pub struct NotificationEmail {
    pub alias: &'static str,
    /// The values as read. What is sent is [`EmailTemplate::variables`], which removes the markup.
    pub variables: HashMap<String, Value>,
}

impl EmailTemplate for NotificationEmail {
    fn alias(&self) -> &'static str {
        self.alias
    }

    /// The variables as sent, without `<` nor `>` (MAIR-1509): Resend inserts them as they are in
    /// the HTML, and titles and names are typed by users. Done here, on everything the mailer reads,
    /// so that a new variable cannot skip it. The characters are removed, not escaped: `SUMMARY` is
    /// also the subject, which would show the entities. The links never hold them.
    fn variables(&self) -> HashMap<String, Value> {
        let mut variables = self.variables.clone();
        for value in variables.values_mut() {
            if let Value::String(text) = value {
                text.retain(|c| !matches!(c, '<' | '>'));
            }
        }
        variables
    }
}

/// What sends the e-mails: Resend in production, a recorder in the tests.
pub trait EmailSender: Send + Sync + 'static {
    /// Sends `email` to `to`; the error carries no address nor value (it is logged).
    fn send<'a>(
        &'a self,
        to: &'a str,
        email: &'a NotificationEmail,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
}

/// Longest wait for the answer of the e-mail service to one e-mail.
const SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

impl EmailSender for ResendMailer {
    fn send<'a>(
        &'a self,
        to: &'a str,
        email: &'a NotificationEmail,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            // The Resend client has no deadline of its own: without one a request that is accepted but
            // never answered would hold the single mail worker until a restart. A timed-out e-mail may
            // have been accepted, so it is recorded as a refused attempt like any other.
            match tokio::time::timeout(SEND_TIMEOUT, TemplateMailer::send(self, to, email)).await {
                Ok(sent) => sent.map(|_| ()).map_err(|e| e.to_string()),
                Err(_) => Err("the e-mail service did not answer in time".to_string()),
            }
        })
    }
}

/// The alias of the template of `kind`.
#[must_use]
pub const fn template_alias(kind: NotificationType) -> &'static str {
    match kind {
        NotificationType::Mention => "notification-mention",
        NotificationType::TaskAssigned => "notification-task-assigned",
        NotificationType::EventInvited => "notification-event-invited",
        NotificationType::TrainingReminder => "notification-training-reminder",
        NotificationType::LoginAlert => "notification-login-alert",
    }
}

/// Builds the e-mails of the claimed notifications.
#[derive(Debug, Clone)]
pub struct Mailer {
    /// `APP_PUBLIC_URL` without its trailing slash.
    pub public_url: String,
    pub mairie_name: Option<String>,
}

impl Mailer {
    /// `None` when `public_url` is not an absolute `http(s)` URL.
    #[must_use]
    pub fn new(public_url: &str, mairie_name: Option<String>) -> Option<Self> {
        let url = public_url.trim().trim_end_matches('/');
        let valid = url.split_once("://").is_some_and(|(scheme, rest)| {
            (scheme == "https" || scheme == "http") && !rest.is_empty()
        }) && !url.chars().any(char::is_whitespace);
        valid.then(|| Self {
            public_url: url.to_string(),
            mairie_name: mairie_name
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty()),
        })
    }

    fn link(&self, target: &Value) -> String {
        format!(
            "{}{}",
            self.public_url,
            link_path(target).unwrap_or_else(|| "/".to_string())
        )
    }

    fn base_variables(&self, first_name: &str) -> HashMap<String, Value> {
        let mut variables = HashMap::from([("USER_FIRST_NAME".to_string(), json!(first_name))]);
        if let Some(mairie_name) = &self.mairie_name {
            variables.insert("MAIRIE_NAME".to_string(), json!(mairie_name));
        }
        variables
    }

    /// The e-mail of one notification, `None` for a type that is never e-mailed.
    #[must_use]
    pub fn single(&self, queued: &QueuedEmail) -> Option<NotificationEmail> {
        let kind = NotificationType::parse(&queued.r#type).filter(|kind| kind.emailed())?;
        let mut variables = self.base_variables(&queued.first_name);
        let actor = queued.actor.as_ref().map(|actor| {
            format!("{} {}", actor.first_name, actor.last_name)
                .trim()
                .to_string()
        });
        variables.insert("ACTOR_NAME".to_string(), json!(actor.unwrap_or_default()));
        variables.insert(
            "TITLE".to_string(),
            json!(queued
                .target
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")),
        );
        variables.insert(
            "SUMMARY".to_string(),
            json!(label(kind, queued.actor.as_ref(), &queued.target)),
        );
        variables.insert("LINK".to_string(), json!(self.link(&queued.target)));
        Some(NotificationEmail {
            alias: template_alias(kind),
            variables,
        })
    }

    /// The digest of the notifications of one recipient (`items`, oldest first).
    #[must_use]
    pub fn digest(&self, items: &[QueuedEmail]) -> Option<NotificationEmail> {
        let first = items.first()?;
        let lines: Vec<String> = items
            .iter()
            .filter_map(|queued| {
                let kind = NotificationType::parse(&queued.r#type).filter(|kind| kind.emailed())?;
                Some(format!(
                    "• {} : {}",
                    label(kind, queued.actor.as_ref(), &queued.target),
                    self.link(&queued.target)
                ))
            })
            .collect();
        if lines.is_empty() {
            return None;
        }
        let mut variables = self.base_variables(&first.first_name);
        variables.insert("COUNT".to_string(), json!(lines.len()));
        variables.insert("ITEMS".to_string(), json!(lines.join("\n")));
        variables.insert("LINK".to_string(), json!(format!("{}/", self.public_url)));
        Some(NotificationEmail {
            alias: "notification-digest",
            variables,
        })
    }
}

/// One round of the mailer: the immediate e-mails, then the digests that are due. Returns how many
/// e-mails were sent.
pub async fn send_due(
    smart_db: &SmartDatabase,
    mailer: &Mailer,
    sender: &dyn EmailSender,
) -> usize {
    let mut sent = 0;
    for digest in [false, true] {
        // On the fly, nothing is capped: one notification (or one digest recipient, whose pending
        // notifications go in a single e-mail) is claimed and sent, until nothing is due. The claim
        // is leased, so a row is not claimed twice in a round, and it is made right before the
        // send, so the lease cannot run out while other e-mails are being sent.
        let mut phase_sends = 0;
        loop {
            // Bounded per round, so a steady flow of immediate e-mails cannot keep the digests from ever being sent:
            // what is left waits for the next round, which starts with the immediate ones again.
            if phase_sends >= PHASE_SENDS {
                break;
            }
            let claim = if digest {
                ClaimEmailsQueryView::digest(1, MAX_ATTEMPTS)
            } else {
                ClaimEmailsQueryView::immediate(BATCH, MAX_ATTEMPTS)
            };
            let claimed: Vec<QueuedEmail> = match smart_db.fetch_all(&claim).await {
                Ok(claimed) if !claimed.is_empty() => claimed,
                Ok(_) => break,
                Err(e) => {
                    tracing::warn!("Notification e-mails: queue unreadable: {e}");
                    break;
                }
            };
            let mut by_recipient: BTreeMap<u64, Vec<QueuedEmail>> = BTreeMap::new();
            for queued in claimed {
                by_recipient
                    .entry(queued.recipient_id)
                    .or_default()
                    .push(queued);
            }
            for (recipient_id, items) in by_recipient {
                let (wanted, dropped): (Vec<QueuedEmail>, Vec<QueuedEmail>) =
                    items.into_iter().partition(|queued| queued.email_on);
                record(smart_db, &dropped, EmailOutcome::Dropped).await;
                let batches: Vec<(Vec<QueuedEmail>, Option<NotificationEmail>)> = if digest {
                    let email = mailer.digest(&wanted);
                    vec![(wanted, email)]
                } else {
                    wanted
                        .into_iter()
                        .map(|queued| {
                            let email = mailer.single(&queued);
                            (vec![queued], email)
                        })
                        .collect()
                };
                for (batch, email) in batches {
                    let Some(first) = batch.first() else { continue };
                    let Some(email) = email else {
                        record(smart_db, &batch, EmailOutcome::Dropped).await;
                        continue;
                    };
                    match sender.send(&first.email, &email).await {
                        Ok(()) => {
                            record(smart_db, &batch, EmailOutcome::Sent).await;
                            sent += 1;
                            phase_sends += 1;
                        }
                        Err(e) => {
                            tracing::warn!(
                                recipient_id,
                                alias = email.alias,
                                "Notification e-mail refused: {e}"
                            );
                            record(
                                smart_db,
                                &batch,
                                EmailOutcome::Refused {
                                    max_attempts: MAX_ATTEMPTS,
                                },
                            )
                            .await;
                        }
                    }
                }
            }
        }
    }
    sent
}

async fn record(smart_db: &SmartDatabase, batch: &[QueuedEmail], outcome: EmailOutcome) {
    if batch.is_empty() {
        return;
    }
    let ids: Vec<u64> = batch.iter().map(|queued| queued.id).collect();
    if let Err(e) = smart_db
        .execute(RecordEmailQueryView::new(&ids, outcome))
        .await
    {
        tracing::error!("Notification e-mails: outcome not recorded: {e}");
    }
}

/// Starts the mailer when the instance can send: Resend configured (`RESEND_API_KEY`,
/// `EMAIL_DOMAIN`) and `APP_PUBLIC_URL` set. Otherwise the e-mails stay pending (purged with their
/// notification) and a warning says why.
pub fn spawn_from_env(smart_db: SmartDatabase) {
    let Some(mailer) =
        get_env_var(APP_PUBLIC_URL).and_then(|url| Mailer::new(&url, get_env_var(MAIRIE_NAME)))
    else {
        tracing::warn!(
            "Notification e-mails disabled: {APP_PUBLIC_URL} is not an absolute http(s) URL"
        );
        return;
    };
    let sender = match ResendMailer::from_env() {
        Ok(sender) => sender,
        Err(e) => {
            tracing::warn!("Notification e-mails disabled: {e}");
            return;
        }
    };
    let interval = get_env_var(EMAIL_INTERVAL)
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .unwrap_or(30);
    spawn(
        smart_db,
        mailer,
        Arc::new(sender),
        Duration::from_secs(interval),
    );
}

/// Runs [`send_due`] every `interval`, forever.
pub fn spawn(
    smart_db: SmartDatabase,
    mailer: Mailer,
    sender: Arc<dyn EmailSender>,
    interval: Duration,
) {
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(interval);
        loop {
            ticks.tick().await;
            send_due(&smart_db, &mailer, sender.as_ref()).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::NotificationActor;

    fn queued(kind: &str, target: Value) -> QueuedEmail {
        QueuedEmail {
            id: 1,
            recipient_id: 2,
            r#type: kind.into(),
            actor: Some(NotificationActor {
                id: 7,
                first_name: "Marie".into(),
                last_name: "Dupont".into(),
            }),
            target,
            attempts: 1,
            email: "agent@example.invalid".into(),
            first_name: "Paul".into(),
            email_on: true,
        }
    }

    #[test]
    fn the_public_url_must_be_absolute() {
        assert!(Mailer::new("https://app.example.fr/", None).is_some());
        assert!(Mailer::new("app.example.fr", None).is_none());
        assert!(Mailer::new("ftp://app", None).is_none());
    }

    #[test]
    fn an_e_mail_per_type_with_the_link_of_the_exact_object() {
        let mailer = Mailer::new("https://app.example.fr/", Some("Mairie de Test".into())).unwrap();
        let email = mailer
            .single(&queued(
                "task_assigned",
                json!({ "kind": "task", "id": 9, "project_id": 3, "title": "Budget" }),
            ))
            .unwrap();
        assert_eq!(email.alias, "notification-task-assigned");
        assert_eq!(
            email.variables["LINK"],
            json!("https://app.example.fr/projets?project=3&task=9")
        );
        assert_eq!(email.variables["ACTOR_NAME"], json!("Marie Dupont"));
        assert_eq!(email.variables["TITLE"], json!("Budget"));
        assert_eq!(email.variables["USER_FIRST_NAME"], json!("Paul"));
        assert_eq!(email.variables["MAIRIE_NAME"], json!("Mairie de Test"));
        assert!(mailer
            .single(&queued("login_alert", json!({ "kind": "session" })))
            .is_none());
    }

    const LINK_MARKUP: &str = r#"<a href="https://evil.example">x</a>"#;

    /// Every text variable the e-mail service receives, `LINK` included.
    fn assert_no_markup(email: &NotificationEmail) {
        for (name, value) in EmailTemplate::variables(email) {
            let text = value.to_string();
            assert!(!text.contains(['<', '>']), "{name}: {text}");
        }
    }

    #[test]
    fn mair_1509_a_single_e_mail_carries_no_markup_from_a_title_or_a_name() {
        let mairie = format!("Mairie {LINK_MARKUP}");
        let mailer = Mailer::new("https://app.example.fr", Some(mairie)).unwrap();
        let mut item = queued(
            "task_assigned",
            json!({ "kind": "task", "id": 9, "project_id": 3, "title": LINK_MARKUP }),
        );
        item.first_name = LINK_MARKUP.into();
        item.actor.as_mut().unwrap().last_name = LINK_MARKUP.into();
        let email = mailer.single(&item).unwrap();
        assert_no_markup(&email);

        let plain = r#"a href="https://evil.example"x/a"#;
        let sent = EmailTemplate::variables(&email);
        assert_eq!(sent["TITLE"], json!(plain));
        assert_eq!(sent["USER_FIRST_NAME"], json!(plain));
        assert_eq!(sent["ACTOR_NAME"], json!(format!("Marie {plain}")));
        assert_eq!(sent["MAIRIE_NAME"], json!(format!("Mairie {plain}")));
        assert_eq!(
            sent["SUMMARY"],
            json!(format!("Marie {plain} vous a assigné la tâche « {plain} »"))
        );
        assert_eq!(
            sent["LINK"],
            json!("https://app.example.fr/projets?project=3&task=9")
        );
    }

    #[test]
    fn mair_1509_a_digest_carries_no_markup_and_keeps_its_links() {
        let mailer = Mailer::new("https://app.example.fr", None).unwrap();
        let email = mailer
            .digest(&[
                queued(
                    "training_reminder",
                    json!({ "kind": "course", "id": 11, "title": LINK_MARKUP }),
                ),
                queued(
                    "mention",
                    json!({ "kind": "message", "id": 118, "chat_id": 5, "title": LINK_MARKUP }),
                ),
            ])
            .unwrap();
        assert_no_markup(&email);
        let sent = EmailTemplate::variables(&email);
        assert_eq!(sent["COUNT"], json!(2));
        let items = sent["ITEMS"].as_str().unwrap();
        assert_eq!(items.lines().count(), 2);
        assert!(items.contains(" : https://app.example.fr/e-learning?course=11"));
        assert!(items.contains(" : https://app.example.fr/messagerie?conversation=5&message=118"));
        assert_eq!(sent["LINK"], json!("https://app.example.fr/"));
    }

    #[test]
    fn mair_1509_ampersands_accents_and_quotes_are_sent_as_typed() {
        let title = r#"Été & "budget" : l'école d’Évreux"#;
        let mailer = Mailer::new("https://app.example.fr", None).unwrap();
        let item = queued(
            "event_invited",
            json!({ "kind": "event", "id": 7, "date": "2026-12-18", "title": title }),
        );
        let sent = EmailTemplate::variables(&mailer.single(&item).unwrap());
        assert_eq!(sent["TITLE"], json!(title));
        assert_eq!(
            sent["SUMMARY"],
            json!(format!(
                "Marie Dupont vous a invité à l’événement « {title} »"
            ))
        );
        let digest = EmailTemplate::variables(&mailer.digest(&[item]).unwrap());
        assert!(digest["ITEMS"].as_str().unwrap().contains(title));
    }

    #[test]
    fn the_digest_lists_every_notification() {
        let mailer = Mailer::new("https://app.example.fr", None).unwrap();
        let email = mailer
            .digest(&[
                queued(
                    "mention",
                    json!({ "kind": "message", "id": 118, "chat_id": 5 }),
                ),
                queued(
                    "training_reminder",
                    json!({ "kind": "course", "id": 11, "title": "RGPD" }),
                ),
            ])
            .unwrap();
        assert_eq!(email.alias, "notification-digest");
        assert_eq!(email.variables["COUNT"], json!(2));
        let items = email.variables["ITEMS"].as_str().unwrap();
        assert!(items.contains("https://app.example.fr/messagerie?conversation=5&message=118"));
        assert!(items.contains("https://app.example.fr/e-learning?course=11"));
        assert!(mailer.digest(&[]).is_none());
    }
}
