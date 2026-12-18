//! MAIR-1483: a direct chat tells whether the other participant is connected, on this replica or on
//! another one (through Redis); a group chat has no presence.

use actix_web::http::{Method, StatusCode};
use actix_web::web;
use mairie360_api_lib::database::db_interface::QueryParam;
use mairie360_api_lib::state::AppState;
use mairie360_api_lib::test_setup::redis_setup::start_redis_container;
use message_api::realtime::presence;
use serde_json::{json, Value};

use super::harness::{request, states};
use crate::common::{get_fixture_db, message_db_url, plain_user, RawQuery};

fn listed(body: &Value, chat_id: u64) -> &Value {
    body["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|chat| chat["id"] == chat_id)
        .expect("the chat is listed")
}

#[actix_web::test]
async fn a_direct_chat_follows_the_connections_of_the_contact() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let caller = plain_user(&db).await;
    let contact = plain_user(&db).await;
    let (_, direct) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/direct/", Some(caller))
            .set_json(json!({ "contact_id": contact }))
    );
    let chat_id = direct["id"].as_u64().unwrap();

    let (status, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(caller)));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed(&body, chat_id)["contact_online"], false);

    // A socket open on this replica: online, in the list and in the header of the chat.
    let (sender, _signals) = tokio::sync::mpsc::channel(8);
    let connection = sse.register_connection(contact, sender);
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(caller)));
    assert_eq!(listed(&body, chat_id)["contact_online"], true);
    let (_, page) = send_json!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat_id}/"),
            Some(caller)
        )
    );
    assert_eq!(page["chat"]["contact_online"], true);

    // Closed: offline again (nothing was written to Redis by a bare registration).
    sse.remove_connection(contact, connection);
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(caller)));
    assert_eq!(listed(&body, chat_id)["contact_online"], false);
}

#[actix_web::test]
async fn a_contact_connected_to_another_replica_is_online() {
    let (_container, redis) = start_redis_container().await;
    let (_, sse) = states().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), message_db_url().await).await);
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let caller = plain_user(&db).await;
    let contact = plain_user(&db).await;
    let (_, direct) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/direct/", Some(caller))
            .set_json(json!({ "contact_id": contact }))
    );
    let chat_id = direct["id"].as_u64().unwrap();

    // No connection on this replica: only the shared Redis key says the contact is there.
    presence::mark_online(&state, contact).await;
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(caller)));
    assert_eq!(listed(&body, chat_id)["contact_online"], true);
}

#[actix_web::test]
async fn a_group_chat_has_no_presence() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let author = plain_user(&db).await;
    let member = plain_user(&db).await;
    let (_, group) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/", Some(author))
            .set_json(json!({ "name": "Voirie", "members": [member] }))
    );
    let chat_id = group["id"].as_u64().unwrap();
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(author)));
    assert!(listed(&body, chat_id)["contact_online"].is_null());
}

/// The direct chat names the groups of the contact, in the list and in the header; nothing for a
/// contact without group, nor for a group chat.
#[actix_web::test]
async fn a_direct_chat_carries_the_department_of_the_contact() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let caller = plain_user(&db).await;
    let contact = plain_user(&db).await;
    let (_, direct) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/direct/", Some(caller))
            .set_json(json!({ "contact_id": contact }))
    );
    let chat_id = direct["id"].as_u64().unwrap();
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(caller)));
    assert!(listed(&body, chat_id)["contact_department"].is_null());

    let group = db
        .fetch_scalar::<i32, _>(&RawQuery::new(
            "INSERT INTO groups (owner_id, name) \
             VALUES ($1, 'Urbanisme ' || left(gen_random_uuid()::text, 8)) RETURNING id",
            vec![QueryParam::I32(contact as i32)],
        ))
        .await
        .unwrap();
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(caller)));
    let department = listed(&body, chat_id)["contact_department"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        department.starts_with("Urbanisme "),
        "group {group}: {body}"
    );
    let (_, page) = send_json!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat_id}/"),
            Some(caller)
        )
    );
    assert_eq!(page["chat"]["contact_department"], department.as_str());
}
