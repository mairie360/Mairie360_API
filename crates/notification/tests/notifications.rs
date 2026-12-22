//! The Notification module against a real database (Database MAIR-1393) and, for the relay, a real
//! Redis. Each test takes a database of its own (`isolated_db`): they count notifications.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use actix_web::http::StatusCode;
use actix_web::{test, web, App};
use futures_util::{SinkExt as _, StreamExt as _};
use mairie360_api_lib::database::db_interface::Database;
use mairie360_api_lib::email::EmailTemplate;
use mairie360_api_lib::redis::redis_interface::Redis;
use mairie360_api_lib::security::JwtMiddleware;
use mairie360_api_lib::smart_db::SmartDatabase;
use mairie360_api_lib::state::AppState;
use mairie360_api_lib::test_setup::http_setup::{authorization, init_test_jwt_env, status_of};
use mairie360_api_lib::test_setup::isolated::{isolated_db, IsolatedDb};
use mairie360_api_lib::test_setup::redis_setup::start_redis_container;
use notification::email::{send_due, EmailSender, Mailer, NotificationEmail, MAX_ATTEMPTS};
use notification::hub::{NotificationHub, NotificationSignal};
use notification::{emit, NotificationInput, NotificationType};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tokio::sync::mpsc;

/// Postgres role of the business API (Database `api_roles.sql`): the code under test runs as it.
const API_ROLE: &str = "mairie360_api";
/// No Redis behind it: the views declare no cache key, the relay never subscribes.
const NO_REDIS: &str = "redis://127.0.0.1:1";

struct Fixture {
    _db: IsolatedDb,
    /// Superuser pool, for the fixtures only.
    admin: PgPool,
    /// The code under test, connected as [`API_ROLE`].
    smart_db: SmartDatabase,
    state: web::Data<AppState>,
}

async fn fixture() -> Fixture {
    init_test_jwt_env();
    let db = isolated_db().await;
    let admin = PgPool::connect(&db.url()).await.expect("superuser pool");
    let url = db.url_as(API_ROLE);
    let smart_db = SmartDatabase::new(Database::new(&url).await, Redis::new(NO_REDIS));
    let state = web::Data::new(AppState::new(String::new(), url).await);
    Fixture {
        _db: db,
        admin,
        smart_db,
        state,
    }
}

impl Fixture {
    async fn user(&self, first_name: &str) -> u64 {
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO users (first_name, last_name, email) VALUES ($1, 'Agent', $2) RETURNING id",
        )
        .bind(first_name)
        .bind(format!("{}.{}@notifications.test", first_name.to_lowercase(), uuid()))
        .fetch_one(&self.admin)
        .await
        .expect("user created");
        u64::try_from(id).unwrap()
    }

    async fn settings(&self, user_id: u64, sql_set: &str) {
        let id = i32::try_from(user_id).unwrap();
        sqlx::query("INSERT INTO user_notification_settings (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING")
            .bind(id)
            .execute(&self.admin)
            .await
            .unwrap();
        let sql = format!("UPDATE user_notification_settings SET {sql_set} WHERE user_id = $1");
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .execute(&self.admin)
            .await
            .unwrap();
    }

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(&self.admin)
            .await
            .unwrap();
    }

    async fn rows(&self, recipient: u64) -> Vec<(String, Value, String)> {
        sqlx::query(
            "SELECT type, target, email_status FROM notifications WHERE recipient_id = $1 ORDER BY id",
        )
        .bind(i32::try_from(recipient).unwrap())
        .fetch_all(&self.admin)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.get("type"), row.get("target"), row.get("email_status")))
        .collect()
    }

    /// Emits `input` and commits, for a notification nobody listens to.
    async fn seed(&self, input: &NotificationInput) {
        let _ = self.emitted(input).await;
    }

    /// Emits `input` in a committed transaction of the API role.
    async fn emitted(&self, input: &NotificationInput) -> notification::Emitted {
        let mut tx = self.smart_db.begin().await.unwrap();
        let emitted = emit(&mut tx, input).await.unwrap();
        tx.commit().await.unwrap();
        emitted
    }
}

fn uuid() -> String {
    format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

fn task(recipient: u64, actor: u64) -> NotificationInput {
    NotificationInput::task_assigned(recipient, actor, 3, 9, "Préparer le conseil")
}

// ---------------------------------------------------------------------------------------- emit

#[actix_web::test]
async fn mair_1394_a_rolled_back_action_leaves_no_notification() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);

    let mut tx = f.smart_db.begin().await.unwrap();
    let emitted = emit(&mut tx, &task(agent, actor)).await.unwrap();
    assert_eq!(
        emitted.recipients(),
        vec![agent],
        "written in the transaction"
    );
    tx.rollback().await.unwrap();
    assert!(f.rows(agent).await.is_empty(), "the rollback took it away");

    let emitted = f.emitted(&task(agent, actor)).await;
    let rows = f.rows(agent).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "task_assigned");
    assert_eq!(
        rows[0].1,
        json!({ "kind": "task", "id": 9, "project_id": 3, "title": "Préparer le conseil" })
    );
    let stored = &emitted.notifications[0];
    assert_eq!(stored.notification.r#type, NotificationType::TaskAssigned);
    assert_eq!(
        stored
            .notification
            .actor
            .as_ref()
            .map(|a| a.first_name.as_str()),
        Some("Omar")
    );
}

#[actix_web::test]
async fn mair_1394_the_author_and_the_settings_of_the_recipient_decide() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);

    // The author of the action is never notified of it.
    assert!(f.emitted(&task(actor, actor)).await.is_empty());

    // A type turned off is not written; the others still are, with their e-mail by default.
    f.settings(agent, "projects = FALSE").await;
    assert!(f.emitted(&task(agent, actor)).await.is_empty());
    f.seed(&NotificationInput::mention(agent, actor, 5, 118, None))
        .await;
    assert_eq!(
        f.rows(agent)
            .await
            .iter()
            .map(|r| (r.0.as_str(), r.2.as_str()))
            .collect::<Vec<_>>(),
        vec![("mention", "pending")]
    );

    // E-mails turned off: written, never e-mailed.
    f.settings(agent, "email = FALSE").await;
    f.seed(&NotificationInput::event_invited(
        agent,
        actor,
        7,
        "Réunion",
        "2026-12-18",
    ))
    .await;
    assert_eq!(f.rows(agent).await[1].2, "none");

    // An archived or suspended account gets nothing.
    let archived = f.user("Paul").await;
    f.sql(&format!(
        "UPDATE users SET is_archived = TRUE, status = 'archived' WHERE id = {archived}"
    ))
    .await;
    assert!(f.emitted(&task(archived, actor)).await.is_empty());
}

// -------------------------------------------------------------------------------------- routes

macro_rules! app {
    ($f:expr, $hub:expr) => {
        test::init_service(
            App::new()
                .app_data($f.state.clone())
                .app_data(web::Data::from($hub.clone()))
                .service(
                    web::scope("/api")
                        .wrap(JwtMiddleware)
                        .configure(notification::endpoints::config),
                ),
        )
        .await
    };
}

#[actix_web::test]
async fn mair_1394_an_agent_lists_counts_and_consumes_their_own_notifications_only() {
    let f = fixture().await;
    let (agent, other, actor) = (
        f.user("Nina").await,
        f.user("Lea").await,
        f.user("Omar").await,
    );
    let hub = NotificationHub::start(f.smart_db.clone(), None);
    let app = app!(f, hub);
    let first = f.emitted(&task(agent, actor)).await.notifications[0]
        .notification
        .id;
    let second = f
        .emitted(&NotificationInput::training_reminder(
            agent, actor, 11, "RGPD",
        ))
        .await
        .notifications[0]
        .notification
        .id;
    f.seed(&task(other, actor)).await;

    let page: Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/notifications/?limit=1")
            .insert_header(authorization(agent))
            .to_request(),
    )
    .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["id"], json!(second), "newest first");
    assert_eq!(
        page["items"][0]["actor"],
        json!({ "id": actor, "first_name": "Omar", "last_name": "Agent" })
    );
    assert_eq!(page["next_before"], json!(second));
    let page: Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get()
            .uri(&format!("/api/v1/notifications/?before={second}"))
            .insert_header(authorization(agent))
            .to_request(),
    )
    .await;
    assert_eq!(
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["id"].clone())
            .collect::<Vec<_>>(),
        vec![json!(first)]
    );
    assert_eq!(page["next_before"], Value::Null);

    let count: Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/notifications/unread-count/")
            .insert_header(authorization(agent))
            .to_request(),
    )
    .await;
    assert_eq!(count, json!({ "unread_count": 2 }));

    // Another agent neither reads nor consumes them.
    let theirs: Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/notifications/")
            .insert_header(authorization(other))
            .to_request(),
    )
    .await;
    assert_eq!(theirs["items"].as_array().unwrap().len(), 1);
    assert_ne!(theirs["items"][0]["id"], json!(first));
    let status = status_of(
        &app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/notifications/{first}/"))
            .insert_header(authorization(other))
            .to_request(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(f.rows(agent).await.len(), 2, "still there");

    // The agent consumes one, then all.
    let status = status_of(
        &app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/notifications/{first}/"))
            .insert_header(authorization(agent))
            .to_request(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let status = status_of(
        &app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/notifications/{first}/"))
            .insert_header(authorization(agent))
            .to_request(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "consumed once");
    let status = status_of(
        &app,
        test::TestRequest::delete()
            .uri("/api/v1/notifications/")
            .insert_header(authorization(agent))
            .to_request(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(f.rows(agent).await.is_empty());
    assert_eq!(f.rows(other).await.len(), 1, "the other agent keeps theirs");
}

#[actix_web::test]
async fn mair_1394_wrong_parameters_and_no_token_are_refused() {
    let f = fixture().await;
    let agent = f.user("Nina").await;
    let hub = NotificationHub::start(f.smart_db.clone(), None);
    let app = app!(f, hub);
    for uri in [
        "/api/v1/notifications/?limit=0",
        "/api/v1/notifications/?limit=101",
        "/api/v1/notifications/?before=abc",
        "/api/v1/notifications/?before=0",
    ] {
        let resp = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(uri)
                .insert_header(authorization(agent))
                .to_request(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{uri}");
    }
    let status = status_of(
        &app,
        test::TestRequest::delete()
            .uri("/api/v1/notifications/abc/")
            .insert_header(authorization(agent))
            .to_request(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let status = status_of(
        &app,
        test::TestRequest::get()
            .uri("/api/v1/notifications/")
            .to_request(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

// -------------------------------------------------------------------------------------- stream

/// Registers a connection of `user` on `hub` and returns what it receives.
fn connect(hub: &NotificationHub, user: u64) -> mpsc::Receiver<Result<web::Bytes, String>> {
    let (sender, receiver) = mpsc::channel(10);
    hub.registry().register(user, sender);
    receiver
}

async fn frame(receiver: &mut mpsc::Receiver<Result<web::Bytes, String>>) -> NotificationSignal {
    let bytes = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("a frame in time")
        .expect("open")
        .expect("a frame");
    serde_json::from_slice(&bytes).unwrap()
}

async fn nothing(receiver: &mut mpsc::Receiver<Result<web::Bytes, String>>) {
    assert!(
        tokio::time::timeout(Duration::from_millis(400), receiver.recv())
            .await
            .is_err(),
        "no frame expected"
    );
}

#[actix_web::test]
async fn mair_1395_a_client_only_receives_its_own_notifications() {
    let f = fixture().await;
    let (agent, other, actor) = (
        f.user("Nina").await,
        f.user("Lea").await,
        f.user("Omar").await,
    );
    let hub = NotificationHub::start(f.smart_db.clone(), None);
    let mut mine = connect(&hub, agent);
    let mut theirs = connect(&hub, other);

    hub.publish(f.emitted(&task(agent, actor)).await).await;
    let signal = frame(&mut mine).await;
    assert_eq!(signal.r#type, "NOTIFICATION");
    assert_eq!(signal.unread_count, 1);
    assert_eq!(signal.notification.unwrap().target["kind"], json!("task"));
    nothing(&mut theirs).await;

    hub.consumed(agent).await;
    let signal = frame(&mut mine).await;
    assert_eq!(
        (signal.r#type.as_str(), signal.unread_count),
        ("UNREAD_COUNT", 1)
    );
}

#[actix_web::test]
async fn mair_1395_a_notification_emitted_on_one_pod_reaches_a_client_of_the_other() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);
    let (_redis, config) = start_redis_container().await;
    let pod_a = NotificationHub::start(f.smart_db.clone(), Some(&config.url));
    let pod_b = NotificationHub::start(f.smart_db.clone(), Some(&config.url));
    for _ in 0..100 {
        if pod_a.is_relayed() && pod_b.is_relayed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        pod_a.is_relayed() && pod_b.is_relayed(),
        "both pods subscribed"
    );
    let mut on_b = connect(&pod_b, agent);

    pod_a.publish(f.emitted(&task(agent, actor)).await).await;
    assert_eq!(frame(&mut on_b).await.r#type, "NOTIFICATION");
    nothing(&mut on_b).await;
}

#[actix_web::test]
async fn mair_1395_the_websocket_pushes_the_notifications_of_the_signed_in_agent() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);
    let hub = NotificationHub::start(f.smart_db.clone(), None);
    let state = f.state.clone();
    let server_hub = hub.clone();
    let server = actix_test::start(move || {
        App::new()
            .app_data(state.clone())
            .app_data(web::Data::from(server_hub.clone()))
            .service(
                web::scope("/api")
                    .wrap(JwtMiddleware)
                    .configure(notification::endpoints::config),
            )
    });

    // Without a token: refused before the upgrade.
    let refused = awc::Client::new()
        .ws(server.url("/api/v1/notifications/ws"))
        .connect()
        .await;
    assert!(refused.is_err());

    let (header, value) = authorization(agent);
    let (_response, mut socket) = awc::Client::new()
        .ws(server.url("/api/v1/notifications/ws"))
        .set_header(header, value)
        .connect()
        .await
        .expect("upgraded");
    for _ in 0..50 {
        if hub.registry().online_agents.contains_key(&agent) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    hub.publish(f.emitted(&task(agent, actor)).await).await;
    let frame = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match socket.next().await {
                Some(Ok(awc::ws::Frame::Text(text))) => break text,
                Some(Ok(_)) => continue,
                other => panic!("socket ended: {other:?}"),
            }
        }
    })
    .await
    .expect("a frame in time");
    let signal: NotificationSignal = serde_json::from_slice(&frame).unwrap();
    assert_eq!(signal.r#type, "NOTIFICATION");
    assert_eq!(signal.unread_count, 1);
    socket.send(awc::ws::Message::Close(None)).await.ok();
}

// --------------------------------------------------------------------------- sign-in alerts

#[actix_web::test]
async fn mair_1396_a_sign_in_alert_gives_one_notification_on_the_stream() {
    let f = fixture().await;
    let agent = f.user("Nina").await;
    f.sql(&format!(
        "INSERT INTO session_security_alerts (session_id, user_id, level) VALUES (gen_random_uuid(), {agent}, 'certain'); \
         INSERT INTO session_security_alerts (session_id, user_id, level, acknowledged_at) VALUES (gen_random_uuid(), {agent}, 'possible', now())"
    )).await;
    let hub = NotificationHub::start(f.smart_db.clone(), None);
    let mut mine = connect(&hub, agent);

    assert_eq!(
        notification::tasks::notify_login_alerts(&f.smart_db, Some(&hub)).await,
        1,
        "the acknowledged one is left out"
    );
    assert_eq!(
        notification::tasks::notify_login_alerts(&f.smart_db, Some(&hub)).await,
        0,
        "once per alert"
    );
    let signal = frame(&mut mine).await;
    let notification = signal.notification.unwrap();
    assert_eq!(notification.r#type, NotificationType::LoginAlert);
    assert_eq!(notification.actor, None);
    assert_eq!(notification.target["level"], json!("certain"));
    let rows = f.rows(agent).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].2, "none",
        "the authentication API e-mails the alert itself"
    );
}

// -------------------------------------------------------------------------------------- e-mail

/// Records what it sends, or refuses everything.
#[derive(Default)]
struct Outbox {
    sent: Mutex<Vec<(String, NotificationEmail)>>,
    refuse: bool,
}

impl EmailSender for Outbox {
    fn send<'a>(
        &'a self,
        to: &'a str,
        email: &'a NotificationEmail,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            if self.refuse {
                return Err("refused".into());
            }
            self.sent
                .lock()
                .unwrap()
                .push((to.to_string(), email.clone()));
            Ok(())
        })
    }
}

fn mailer() -> Mailer {
    Mailer::new("https://app.example.fr", Some("Mairie de Test".into())).unwrap()
}

#[actix_web::test]
async fn mair_1397_immediate_mode_sends_one_e_mail_per_notification() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);
    f.seed(&task(agent, actor)).await;
    f.seed(&NotificationInput::mention(agent, actor, 5, 118, None))
        .await;
    let outbox = Arc::new(Outbox::default());

    assert_eq!(send_due(&f.smart_db, &mailer(), outbox.as_ref()).await, 2);
    let sent = outbox.sent.lock().unwrap().clone();
    assert_eq!(
        sent.iter().map(|(_, e)| e.alias).collect::<Vec<_>>(),
        vec!["notification-task-assigned", "notification-mention"]
    );
    assert!(sent.iter().all(|(to, _)| to.starts_with("nina.")));
    assert_eq!(
        sent[0].1.variables["LINK"],
        json!("https://app.example.fr/projets?project=3&task=9")
    );
    assert!(f.rows(agent).await.iter().all(|row| row.2 == "sent"));
    assert_eq!(
        send_due(&f.smart_db, &mailer(), outbox.as_ref()).await,
        0,
        "sent once"
    );
}

#[actix_web::test]
async fn mair_1509_a_stored_title_and_a_name_holding_markup_reach_the_mailer_as_text() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);
    f.sql(&format!(
        "UPDATE users SET first_name = '<b>Omar</b>' WHERE id = {actor}"
    ))
    .await;
    f.seed(&NotificationInput::task_assigned(
        agent,
        actor,
        3,
        9,
        "<a href=\"https://evil.example\">Budget & co</a>",
    ))
    .await;
    let outbox = Arc::new(Outbox::default());

    assert_eq!(send_due(&f.smart_db, &mailer(), outbox.as_ref()).await, 1);
    let sent = outbox.sent.lock().unwrap().clone();
    let variables = EmailTemplate::variables(&sent[0].1);
    assert_eq!(
        variables["TITLE"],
        json!("a href=\"https://evil.example\"Budget & co/a")
    );
    assert!(variables["ACTOR_NAME"]
        .as_str()
        .unwrap()
        .starts_with("bOmar/b"));
    let summary = variables["SUMMARY"].as_str().unwrap();
    assert!(!summary.contains(['<', '>']), "{summary}");
    assert_eq!(
        variables["LINK"],
        json!("https://app.example.fr/projets?project=3&task=9")
    );
}

#[actix_web::test]
async fn mair_1397_a_digest_groups_the_notifications_left_and_e_mails_off_sends_nothing() {
    let f = fixture().await;
    let (agent, quiet, actor) = (
        f.user("Nina").await,
        f.user("Lea").await,
        f.user("Omar").await,
    );
    f.settings(agent, "email_frequency = 'daily'").await;
    f.seed(&task(agent, actor)).await;
    f.seed(&NotificationInput::training_reminder(
        agent, actor, 11, "RGPD",
    ))
    .await;
    let consumed = f
        .emitted(&NotificationInput::event_invited(
            agent,
            actor,
            7,
            "Réunion",
            "2026-12-18",
        ))
        .await;
    let outbox = Arc::new(Outbox::default());

    // Not due yet: the oldest waited less than a day.
    assert_eq!(send_due(&f.smart_db, &mailer(), outbox.as_ref()).await, 0);
    f.sql(&format!("UPDATE notifications SET created_at = now() - interval '25 hours' WHERE recipient_id = {agent}")).await;
    f.sql(&format!(
        "DELETE FROM notifications WHERE id = {}",
        consumed.notifications[0].notification.id
    ))
    .await;
    assert_eq!(
        send_due(&f.smart_db, &mailer(), outbox.as_ref()).await,
        1,
        "one digest"
    );
    let sent = outbox.sent.lock().unwrap().clone();
    assert_eq!(sent[0].1.alias, "notification-digest");
    assert_eq!(
        sent[0].1.variables["COUNT"],
        json!(2),
        "the consumed one is not in it"
    );
    assert!(!sent[0].1.variables["ITEMS"]
        .as_str()
        .unwrap()
        .contains("calendrier"));

    // E-mails turned off after the notification was written: dropped, never sent.
    f.seed(&task(quiet, actor)).await;
    f.settings(quiet, "email = FALSE").await;
    assert_eq!(send_due(&f.smart_db, &mailer(), outbox.as_ref()).await, 0);
    assert_eq!(f.rows(quiet).await[0].2, "none");
}

#[actix_web::test]
async fn mair_1397_a_digest_is_not_cut_at_a_row_cap_and_leaves_nothing_for_the_next_round() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);
    f.settings(agent, "email_frequency = 'daily'").await;
    f.seed(&task(agent, actor)).await;
    // 1 001 pending notifications, all past the daily period.
    f.sql(&format!(
        "INSERT INTO notifications (recipient_id, type, actor_id, target, email_status) \
         SELECT recipient_id, type, actor_id, target, email_status \
         FROM notifications, generate_series(1, 1000) WHERE recipient_id = {agent}; \
         UPDATE notifications SET created_at = now() - interval '25 hours' WHERE recipient_id = {agent}"
    ))
    .await;
    let outbox = Arc::new(Outbox::default());

    assert_eq!(
        send_due(&f.smart_db, &mailer(), outbox.as_ref()).await,
        1,
        "one digest for the recipient, whatever the number of rows"
    );
    let sent = outbox.sent.lock().unwrap().clone();
    assert_eq!(sent[0].1.variables["COUNT"], json!(1001));
    assert!(f.rows(agent).await.iter().all(|row| row.2 == "sent"));
    assert_eq!(
        send_due(&f.smart_db, &mailer(), outbox.as_ref()).await,
        0,
        "no second digest for the rows a cap would have left"
    );
}

#[actix_web::test]
async fn mair_1397_a_pending_row_at_the_attempt_ceiling_is_failed_not_sent_again() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);
    f.seed(&task(agent, actor)).await;
    // The fifth refusal could not be recorded: the row is still pending, its backoff is over.
    f.sql(&format!(
        "UPDATE notifications SET email_attempts = {MAX_ATTEMPTS}, \
         email_last_attempt_at = now() - interval '1 day' WHERE recipient_id = {agent}"
    ))
    .await;
    let outbox = Arc::new(Outbox::default());

    assert_eq!(send_due(&f.smart_db, &mailer(), outbox.as_ref()).await, 0);
    assert!(outbox.sent.lock().unwrap().is_empty(), "no sixth attempt");
    let rows = f.rows(agent).await;
    assert_eq!(rows[0].2, "failed");
}

#[actix_web::test]
async fn mair_1397_a_refused_e_mail_is_retried_then_left_failed() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);
    f.seed(&task(agent, actor)).await;
    let refusing = Outbox {
        refuse: true,
        ..Outbox::default()
    };
    for attempt in 1..=MAX_ATTEMPTS {
        // The pause between two attempts is `attempts` minutes: skip it.
        f.sql(&format!("UPDATE notifications SET email_last_attempt_at = now() - interval '1 day' WHERE recipient_id = {agent}")).await;
        assert_eq!(send_due(&f.smart_db, &mailer(), &refusing).await, 0);
        let expected = if attempt < MAX_ATTEMPTS {
            "pending"
        } else {
            "failed"
        };
        assert_eq!(f.rows(agent).await[0].2, expected, "attempt {attempt}");
    }
}

// --------------------------------------------------------------------------------------- purge

#[actix_web::test]
async fn mair_1394_the_purge_removes_the_read_and_the_old_notifications() {
    let f = fixture().await;
    let (agent, actor) = (f.user("Nina").await, f.user("Omar").await);
    for _ in 0..3 {
        f.seed(&task(agent, actor)).await;
    }
    f.sql(&format!(
        "UPDATE notifications SET read_at = now() WHERE id = (SELECT min(id) FROM notifications WHERE recipient_id = {agent}); \
         UPDATE notifications SET created_at = now() - interval '91 days' WHERE id = (SELECT max(id) FROM notifications WHERE recipient_id = {agent})"
    )).await;
    assert_eq!(notification::tasks::purge(&f.smart_db).await, 2);
    assert_eq!(f.rows(agent).await.len(), 1);
}
