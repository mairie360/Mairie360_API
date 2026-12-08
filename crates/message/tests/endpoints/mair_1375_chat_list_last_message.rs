//! MAIR-1375: the chat list carries the start and the date of the latest message of each chat, so
//! that a client can preview it without opening the chat; a deleted message is never previewed.

use actix_web::http::{Method, StatusCode};
use serde_json::{json, Value};

use super::harness::{request, states};
use crate::common::{get_fixture_db, plain_user};

fn listed(body: &Value, chat_id: u64) -> &Value {
    body["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|chat| chat["id"] == chat_id)
        .expect("the chat is listed")
}

#[actix_web::test]
async fn list_previews_the_latest_message_and_follows_its_deletion() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let author = plain_user(&db).await;
    let member = plain_user(&db).await;

    let (_, group) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/", Some(author))
            .set_json(json!({ "name": "Permis de construire", "members": [member] }))
    );
    let chat_id = group["id"].as_u64().unwrap();

    // A chat without message has no preview, but the keys are there (contract shape).
    let (status, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(member)));
    assert_eq!(status, StatusCode::OK);
    let empty = listed(&body, chat_id);
    assert!(empty["last_message"].is_null());
    assert!(empty["last_message_at"].is_null());

    // Two messages: the preview is the latest.
    for content in ["Premier message", "Le dossier est prêt"] {
        let (status, _) = send!(
            app,
            request(
                Method::POST,
                &format!("/api/v1/chats/{chat_id}/messages/"),
                Some(author)
            )
            .set_json(json!({ "content": content }))
        );
        assert_eq!(status, StatusCode::OK);
    }
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(member)));
    let previewed = listed(&body, chat_id);
    assert_eq!(previewed["last_message"], "Le dossier est prêt");
    assert!(previewed["last_message_at"].as_str().is_some());

    // The header of the chat says the same.
    let (_, page) = send_json!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat_id}/"),
            Some(member)
        )
    );
    assert_eq!(page["chat"]["last_message"], "Le dossier est prêt");
    let latest = page["messages"].as_array().unwrap().last().unwrap()["id"].clone();

    // Deleting the latest one: the list falls back to the previous message, never to the deleted text.
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat_id}/messages/{latest}/"),
            Some(author)
        )
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(member)));
    assert_eq!(listed(&body, chat_id)["last_message"], "Premier message");
    assert!(!body.to_string().contains("Le dossier est prêt"));
}

#[actix_web::test]
async fn preview_is_cut_to_two_hundred_characters() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let author = plain_user(&db).await;
    let member = plain_user(&db).await;
    let (_, group) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/", Some(author))
            .set_json(json!({ "name": "Long", "members": [member] }))
    );
    let chat_id = group["id"].as_u64().unwrap();
    let long = "é".repeat(500);
    send!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat_id}/messages/"),
            Some(author)
        )
        .set_json(json!({ "content": long }))
    );
    let (_, body) = send_json!(app, request(Method::GET, "/api/v1/chats/", Some(member)));
    let preview = listed(&body, chat_id)["last_message"].as_str().unwrap();
    assert_eq!(preview.chars().count(), 200);
}
