//! MAIR-1396: each action that notifies writes exactly one notification, for the right agent and
//! the right object, through the real routes of its module.

use actix_web::{test, web, App};
use mairie360_api::endpoints::config_with;
use mairie360_api::modules::ModuleStates;
use mairie360_api_lib::security::JwtMiddleware;
use mairie360_api_lib::state::AppState;
use mairie360_api_lib::test_setup::http_setup::{authorization, init_test_jwt_env, SeededUser};
use mairie360_api_lib::test_setup::isolated::{isolated_db, IsolatedDb};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

/// Nothing listens there: no route read here needs Redis.
const NO_REDIS: &str = "redis://127.0.0.1:1";

/// A file storage that signs nothing: no route of this file reads an attachment.
struct NoStorage;

#[async_trait::async_trait]
impl elearning_api::storage::FileStorage for NoStorage {
    async fn presigned_view_url(
        &self,
        _key: &str,
        _content_type: &str,
    ) -> Result<String, elearning_api::storage::StorageError> {
        unreachable!("no test of this file reads an attachment")
    }
}

struct Stack {
    _db: IsolatedDb,
    admin: PgPool,
    state: web::Data<AppState>,
}

async fn stack() -> Stack {
    init_test_jwt_env();
    let db = isolated_db().await;
    let admin = PgPool::connect(&db.url()).await.expect("superuser pool");
    let state =
        web::Data::new(AppState::new(NO_REDIS.to_owned(), db.url_as("mairie360_api")).await);
    Stack {
        _db: db,
        admin,
        state,
    }
}

impl Stack {
    fn modules(&self) -> ModuleStates {
        ModuleStates {
            calendar: self.state.clone(),
            elearning: elearning_api::ElearningModule::new(
                self.state.clone(),
                std::sync::Arc::new(NoStorage),
            ),
            message: message_api::MessageModule::idle(self.state.clone()),
            notification: notification::NotificationModule::idle(self.state.clone()),
            project: self.state.clone(),
        }
    }

    async fn agent(&self, first_name: &str) -> u64 {
        let id: i32 = sqlx::query_scalar(
            "INSERT INTO users (first_name, last_name, email) VALUES ($1, 'Agent', $2) RETURNING id",
        )
        .bind(first_name)
        .bind(format!("{}.mair1396@notifications.test", first_name.to_lowercase()))
        .fetch_one(&self.admin)
        .await
        .expect("agent created");
        u64::try_from(id).unwrap()
    }

    async fn scalar(&self, sql: &'static str) -> i32 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.admin)
            .await
            .unwrap()
    }

    /// Every notification of the instance: `(recipient, type, actor, target)`.
    async fn notifications(&self) -> Vec<(u64, String, Option<u64>, Value)> {
        sqlx::query("SELECT recipient_id, type, actor_id, target FROM notifications ORDER BY id")
            .fetch_all(&self.admin)
            .await
            .unwrap()
            .into_iter()
            .map(|row| {
                let actor: Option<i32> = row.get("actor_id");
                (
                    u64::try_from(row.get::<i32, _>("recipient_id")).unwrap(),
                    row.get("type"),
                    actor.map(|id| u64::try_from(id).unwrap()),
                    row.get("target"),
                )
            })
            .collect()
    }

    /// `method uri` with `body`, as `user`, on every module; answers the status and the body.
    async fn call(&self, user: u64, request: test::TestRequest) -> (u16, Value) {
        let app = test::init_service(
            App::new().app_data(self.state.clone()).service(
                web::scope("/api")
                    .wrap(JwtMiddleware)
                    .configure(config_with(self.modules())),
            ),
        )
        .await;
        let response = test::call_service(
            &app,
            request.insert_header(authorization(user)).to_request(),
        )
        .await;
        let status = response.status().as_u16();
        let body = test::read_body(response).await;
        (
            status,
            serde_json::from_slice(&body)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned())),
        )
    }
}

async fn admin_id() -> u64 {
    SeededUser::Admin.id().await
}

#[actix_web::test]
async fn mair_1396_a_mention_notifies_the_agent_mentioned() {
    let s = stack().await;
    let admin = admin_id().await;
    let nina = s.agent("Nina").await;
    let (status, chat) = s
        .call(
            admin,
            test::TestRequest::post()
                .uri("/api/v1/chats/")
                .set_json(json!({ "name": "Service urbanisme", "members": [admin, nina] })),
        )
        .await;
    assert!(
        status == 200 || status == 201,
        "chat created: {status} {chat}"
    );
    let chat_id = chat["id"].as_u64().unwrap();

    let (status, posted) = s
        .call(
            admin,
            test::TestRequest::post()
                .uri(&format!("/api/v1/chats/{chat_id}/messages/"))
                .set_json(json!({ "content": "@Nina tu as vu ?", "mentions": [nina] })),
        )
        .await;
    assert_eq!(status, 200, "{posted}");
    let message_id = posted["id"].as_u64().unwrap();

    let rows = s.notifications().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].0, rows[0].1.as_str(), rows[0].2),
        (nina, "mention", Some(admin))
    );
    assert_eq!(rows[0].3["kind"], json!("message"));
    assert_eq!(rows[0].3["chat_id"], json!(chat_id));
    assert_eq!(rows[0].3["id"], json!(message_id));
}

#[actix_web::test]
async fn mair_1396_assigning_a_task_notifies_the_assignee_once() {
    let s = stack().await;
    let admin = admin_id().await;
    let nina = s.agent("Nina").await;
    let group_id: i32 = sqlx::query_scalar(
        "WITH g AS (INSERT INTO groups (owner_id, name) VALUES ($1, 'Conseil') RETURNING id) \
         INSERT INTO group_members (group_id, user_id) SELECT id, $2 FROM g RETURNING group_id",
    )
    .bind(i32::try_from(admin).unwrap())
    .bind(i32::try_from(nina).unwrap())
    .fetch_one(&s.admin)
    .await
    .unwrap();
    let (status, project) = s
        .call(
            admin,
            test::TestRequest::post()
                .uri("/api/v1/projects/")
                .set_json(json!({ "name": "Conseil municipal", "group_id": group_id })),
        )
        .await;
    assert!((200..300).contains(&status), "{status} {project}");
    let project_id = project["project_id"].as_u64().unwrap();
    sqlx::query(
        "INSERT INTO project_members (project_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
    )
    .bind(i32::try_from(project_id).unwrap())
    .bind(i32::try_from(nina).unwrap())
    .execute(&s.admin)
    .await
    .unwrap();

    let (status, task) = s
        .call(
            admin,
            test::TestRequest::post()
                .uri(&format!("/api/v1/projects/{project_id}/tasks/"))
                .set_json(json!({ "name": "Préparer l'ordre du jour", "assigned_to": nina, "fields": [] })),
        )
        .await;
    assert_eq!(status, 200, "{task}");
    let task_id = task["task_id"].as_u64().unwrap();

    // Saving the task again without changing its assignee notifies nobody.
    let (status, body) = s
        .call(
            admin,
            test::TestRequest::patch()
                .uri(&format!("/api/v1/projects/{project_id}/tasks/{task_id}/"))
                .set_json(json!({ "assigned_to": nina })),
        )
        .await;
    assert!((200..300).contains(&status), "{status} {body}");

    let rows = s.notifications().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].0, rows[0].1.as_str(), rows[0].2),
        (nina, "task_assigned", Some(admin))
    );
    assert_eq!(rows[0].3["kind"], json!("task"));
    assert_eq!(rows[0].3["id"], json!(task_id));
    assert_eq!(rows[0].3["project_id"], json!(project_id));
    assert_eq!(rows[0].3["title"], json!("Préparer l'ordre du jour"));
}

#[actix_web::test]
async fn mair_1396_an_event_invitation_notifies_each_participant_but_its_author() {
    let s = stack().await;
    let admin = admin_id().await;
    let nina = s.agent("Nina").await;
    let (status, event) = s
        .call(
            admin,
            test::TestRequest::post()
                .uri("/api/v1/events/")
                .set_json(json!({
                    "name": "Réunion de service",
                    "events_start_time": "2026-12-18T09:00:00Z",
                    "events_end_time": "2026-12-18T10:00:00Z",
                    "members": [nina, admin],
                })),
        )
        .await;
    assert_eq!(status, 201, "{event}");
    let event_id = event["event_id"].as_u64().unwrap();

    let rows = s.notifications().await;
    assert_eq!(rows.len(), 1, "the author is not notified: {rows:?}");
    assert_eq!(
        (rows[0].0, rows[0].1.as_str(), rows[0].2),
        (nina, "event_invited", Some(admin))
    );
    assert_eq!(rows[0].3["kind"], json!("event"));
    assert_eq!(rows[0].3["id"], json!(event_id));
    assert_eq!(rows[0].3["date"], json!("2026-12-18"));
}

#[actix_web::test]
async fn mair_1396_a_training_reminder_notifies_the_agent_reminded() {
    let s = stack().await;
    let admin = admin_id().await;
    let (nina, done) = (s.agent("Nina").await, s.agent("Lea").await);
    let course_id = s
        .scalar(
            "INSERT INTO courses (title, description, is_mandatory, deadline) \
             VALUES ('RGPD', 'Les bases', TRUE, CURRENT_DATE - 1) RETURNING id",
        )
        .await;
    for (user, status) in [(nina, "in_progress"), (done, "completed")] {
        sqlx::query("INSERT INTO user_courses (user_id, course_id, status) VALUES ($1, $2, $3::progress_status)")
            .bind(i32::try_from(user).unwrap())
            .bind(course_id)
            .bind(status)
            .execute(&s.admin)
            .await
            .unwrap();
    }

    let (status, body) = s
        .call(
            admin,
            test::TestRequest::post()
                .uri(&format!(
                    "/api/v1/admin/elearning/formations/{course_id}/reminders/"
                ))
                .set_json(json!({})),
        )
        .await;
    assert!((200..300).contains(&status), "{status} {body}");

    let rows = s.notifications().await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].0, rows[0].1.as_str(), rows[0].2),
        (nina, "training_reminder", Some(admin))
    );
    assert_eq!(rows[0].3["kind"], json!("course"));
    assert_eq!(rows[0].3["id"], json!(course_id));
    assert_eq!(rows[0].3["title"], json!("RGPD"));
}
