//! MAIR-1508: the administration only showed the administrator the groups they belong to.
//! `GET /api/v1/admin/groups/` lists every group and is refused to everyone else, the administrator
//! manages a group without being a member, and `GET /api/v1/groups/` keeps answering the caller's
//! own groups, whatever their role.

use crate::common::{core_db_url, get_raw_pool, own_db_url, users::unique_marker};
use actix_web::{http::Method, http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::test_setup::queries_setup::{seed_password_hash, ADMIN_ID};
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};
use serde_json::{json, Value};
use sqlx::PgPool;

const EVERY_GROUP: &str = "/api/v1/admin/groups/?limit=500";
const OWN_GROUPS: &str = "/api/v1/groups/?limit=500";

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // Same values as `sessions_refresh`: both modules run in the same test binary.
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

/// Calls the API on the database of the test; answers the status and the body (`null` when it is
/// not JSON).
async fn call(
    caller: Option<i32>,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    std::sync::LazyLock::force(&INIT);
    let state = web::Data::new(AppState::new(String::new(), core_db_url().await).await);
    let app = test::init_service(
        App::new().app_data(state).service(
            web::scope("/api")
                .wrap(actix_web::middleware::from_fn(session_guard))
                .wrap(JwtMiddleware)
                .configure(config),
        ),
    )
    .await;
    let mut request = test::TestRequest::default().method(method).uri(uri);
    if let Some(caller) = caller {
        let token = generate_jwt(&caller.to_string(), "user").unwrap();
        request = request.insert_header(("Authorization", format!("Bearer {token}")));
    }
    if let Some(body) = body {
        request = request.set_json(body);
    }
    match test::try_call_service(&app, request.to_request()).await {
        Ok(response) => {
            let status = response.status();
            let body = test::read_body(response).await;
            (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
        }
        Err(error) => (error.as_response_error().status_code(), Value::Null),
    }
}

/// Ids of the groups `caller` reads at `uri`, in the order of the answer.
async fn group_ids(caller: i32, uri: &str) -> Vec<i64> {
    let (status, body) = call(Some(caller), Method::GET, uri, None).await;
    assert_eq!(status, StatusCode::OK, "{uri}");
    body["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["id"].as_i64().unwrap())
        .collect()
}

async fn raw() -> PgPool {
    get_raw_pool(own_db_url().await).await
}

fn admin() -> i32 {
    *ADMIN_ID.get().expect("seeded admin")
}

/// An active account holding `role` alone.
async fn account(raw: &PgPool, role: &str) -> i32 {
    let marker = unique_marker("mair1508");
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO users (first_name, last_name, email, password, status, first_connect, \
         is_archived) VALUES ('Group', $1, $2, $3, 'active', false, false) RETURNING id",
    )
    .bind(&marker)
    .bind(format!("{marker}.{}@example.com", uuid::Uuid::new_v4()))
    .bind(seed_password_hash())
    .fetch_one(raw)
    .await
    .unwrap();
    sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
        .bind(id)
        .execute(raw)
        .await
        .unwrap();
    let granted = sqlx::query(
        "INSERT INTO user_roles (user_id, role_id) SELECT $1, id FROM roles WHERE name = $2",
    )
    .bind(id)
    .bind(role)
    .execute(raw)
    .await
    .unwrap()
    .rows_affected();
    assert_eq!(granted, 1, "role {role}");
    id
}

/// A group of `owner`, its only member (added by the trigger of Database).
async fn group(raw: &PgPool, owner: i32) -> i64 {
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO groups (owner_id, name, description) VALUES ($1, $2, 'mair1508') RETURNING id",
    )
    .bind(owner)
    .bind(format!("mair1508-{}", uuid::Uuid::new_v4()))
    .fetch_one(raw)
    .await
    .unwrap();
    i64::from(id)
}

#[tokio::test]
async fn mair_1508_the_administrator_lists_every_group_member_or_not() {
    let raw = raw().await;
    let owner = account(&raw, "User").await;
    let foreign = group(&raw, owner).await;
    let own = group(&raw, admin()).await;

    let every: Vec<i32> = sqlx::query_scalar("SELECT id FROM groups ORDER BY name, id")
        .fetch_all(&raw)
        .await
        .unwrap();
    let every: Vec<i64> = every.into_iter().map(i64::from).collect();
    assert_eq!(group_ids(admin(), EVERY_GROUP).await, every);

    // Same fields as the list of one's own groups.
    let (_, listed) = call(Some(admin()), Method::GET, EVERY_GROUP, None).await;
    let (_, owned) = call(Some(owner), Method::GET, OWN_GROUPS, None).await;
    let entry = |body: &Value| {
        body["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == json!(foreign))
            .cloned()
            .expect("the group is listed")
    };
    assert_eq!(entry(&listed), entry(&owned));
    assert_eq!(entry(&listed)["owner_id"], json!(owner));

    // The own groups of an administrator do not become every group.
    let mine = group_ids(admin(), OWN_GROUPS).await;
    assert!(mine.contains(&own));
    assert!(!mine.contains(&foreign));
}

#[tokio::test]
async fn mair_1508_every_other_role_is_refused_and_keeps_its_own_groups() {
    let raw = raw().await;
    let owner = account(&raw, "User").await;
    let foreign = group(&raw, owner).await;

    // The mayor holds `read_all` on the groups: the route asks for an administrator, not a right.
    for role in ["Maire", "Responsable", "User", "Guest"] {
        let caller = account(&raw, role).await;
        let own = group(&raw, caller).await;
        let (status, body) = call(Some(caller), Method::GET, EVERY_GROUP, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{role}");
        assert_eq!(body, Value::Null, "{role}");
        let mine = group_ids(caller, OWN_GROUPS).await;
        assert_eq!(mine, [own], "{role} keeps its own groups");
        assert!(!mine.contains(&foreign), "{role}");
    }
    let (status, _) = call(None, Method::GET, EVERY_GROUP, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mair_1508_the_list_is_paginated_like_the_own_groups() {
    let raw = raw().await;
    let owner = account(&raw, "User").await;
    for _ in 0..3 {
        group(&raw, owner).await;
    }
    let every = group_ids(admin(), EVERY_GROUP).await;
    assert_eq!(
        group_ids(admin(), "/api/v1/admin/groups/?limit=2&offset=1").await,
        every[1..3]
    );
    let past_the_end = format!("/api/v1/admin/groups/?offset={}", every.len());
    assert!(group_ids(admin(), &past_the_end).await.is_empty());

    for query in ["limit=0", "limit=501", "offset=1000001", "limit=abc"] {
        let uri = format!("/api/v1/admin/groups/?{query}");
        let (status, _) = call(Some(admin()), Method::GET, &uri, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
}

#[tokio::test]
async fn mair_1508_the_administrator_manages_a_group_without_being_a_member() {
    let raw = raw().await;
    let owner = account(&raw, "User").await;
    let agent = account(&raw, "User").await;
    let id = group(&raw, owner).await;
    let uri = format!("/api/v1/groups/{id}/");
    let members = format!("{uri}users/");

    let (status, body) = call(Some(admin()), Method::GET, &uri, None).await;
    assert_eq!((status, &body["group"]["id"]), (StatusCode::OK, &json!(id)));
    let (status, body) = call(Some(admin()), Method::GET, &members, None).await;
    assert_eq!((status, &body["users"]), (StatusCode::OK, &json!([owner])));
    let (status, body) = call(
        Some(admin()),
        Method::PATCH,
        &uri,
        Some(json!({ "description": "Edited by the administrator" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["description"], json!("Edited by the administrator"));
    let (status, _) = call(
        Some(admin()),
        Method::POST,
        &members,
        Some(json!({ "user_id": agent })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(group_ids(agent, OWN_GROUPS).await, [id]);
    let (status, _) = call(
        Some(admin()),
        Method::DELETE,
        &format!("{members}{agent}/"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(group_ids(agent, OWN_GROUPS).await.is_empty());
    let (status, _) = call(Some(admin()), Method::DELETE, &uri, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!group_ids(admin(), EVERY_GROUP).await.contains(&id));
}
