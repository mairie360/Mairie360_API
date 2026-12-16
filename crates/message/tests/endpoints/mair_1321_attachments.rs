//! MAIR-1321: the attachments of the messages through the real `/api` scope, over a storage that
//! stands for the bucket (it records the uploads and signs fake URLs).
//!
//! A member signs an upload, "sends" the file, posts a message that names it; the other members
//! read it on the message and download it. The rules that keep a file in its chat: only the
//! uploader names it, only in its chat, only once, only once received; only current members
//! download it, never from a deleted message.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use actix_web::http::{Method, StatusCode};
use actix_web::web;
use object_storage::{FileStorage, StorageError};
use serde_json::{json, Value};

use super::harness::{admin_id, request, states};
use crate::common::{get_fixture_db, plain_user};

const STORAGE: &str = "https://storage.test";

/// The bucket: objects by key, with their size.
#[derive(Default)]
struct MockStorage {
    objects: Mutex<HashMap<String, u64>>,
}

impl MockStorage {
    /// The browser's `PUT` to `upload_url`: stores `size` bytes under its key.
    fn receive(&self, upload_url: &str, size: u64) {
        let key = upload_url
            .strip_prefix(&format!("{STORAGE}/"))
            .and_then(|rest| rest.split('?').next())
            .expect("an upload URL of the storage");
        self.objects.lock().unwrap().insert(key.to_string(), size);
    }
}

#[async_trait::async_trait]
impl FileStorage for MockStorage {
    async fn presigned_view_url(&self, key: &str, _: &str) -> Result<String, StorageError> {
        Ok(format!("{STORAGE}/{key}?view"))
    }

    async fn presigned_upload_url(
        &self,
        key: &str,
        content_type: &str,
        size_bytes: u64,
    ) -> Result<String, StorageError> {
        Ok(format!(
            "{STORAGE}/{key}?put&type={content_type}&size={size_bytes}"
        ))
    }

    async fn presigned_download_url(
        &self,
        key: &str,
        _: &str,
        file_name: &str,
    ) -> Result<String, StorageError> {
        Ok(format!("{STORAGE}/{key}?download={file_name}"))
    }

    async fn object_size(&self, key: &str) -> Result<Option<u64>, StorageError> {
        Ok(self.objects.lock().unwrap().get(key).copied())
    }
}

macro_rules! storage_app {
    ($state:expr, $sse:expr, $storage:expr) => {
        actix_web::test::init_service(
            actix_web::App::new()
                .app_data($sse.clone())
                .app_data($state.clone())
                .app_data($storage.clone())
                .service(
                    actix_web::web::scope("/api")
                        .wrap(mairie360_api_lib::security::JwtMiddleware)
                        .configure(message_api::endpoints::config),
                ),
        )
        .await
    };
}

fn storage() -> (Arc<MockStorage>, web::Data<dyn FileStorage>) {
    let mock = Arc::new(MockStorage::default());
    let data: web::Data<dyn FileStorage> = web::Data::from(mock.clone() as Arc<dyn FileStorage>);
    (mock, data)
}

fn pdf(name: &str, size: u64) -> Value {
    json!({ "file_name": name, "content_type": "application/pdf", "size_bytes": size })
}

#[actix_web::test]
async fn mair_1321_a_member_sends_a_file_the_other_members_download() {
    let (state, sse) = states().await;
    let (mock, storage) = storage();
    let app = storage_app!(state, sse, storage);
    let db = get_fixture_db().await;
    let author = plain_user(&db).await;
    let reader = plain_user(&db).await;
    let outsider = plain_user(&db).await;
    let (_, chat) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/", Some(author))
            .set_json(json!({ "name": "Attachments", "members": [author, reader] }))
    );
    let chat_id = chat["id"].as_u64().unwrap();
    let base = format!("/api/v1/chats/{chat_id}");

    // Sign, send, post.
    let (status, upload) = send_json!(
        app,
        request(Method::POST, &format!("{base}/attachments/"), Some(author))
            .set_json(pdf("Compte rendu été.pdf", 2048))
    );
    assert_eq!(status, StatusCode::OK, "{upload}");
    assert_eq!(upload["method"], "PUT");
    assert_eq!(
        upload["headers"],
        json!({ "Content-Type": "application/pdf" })
    );
    let upload_url = upload["upload_url"].as_str().unwrap();
    assert!(
        upload_url.starts_with(&format!("{STORAGE}/messages/{chat_id}/")),
        "{upload_url}"
    );
    assert!(!upload_url.contains("Compte"), "the key holds no file name");
    let attachment_id = upload["id"].as_u64().unwrap();
    mock.receive(upload_url, 2048);

    let (status, posted) = send_json!(
        app,
        request(Method::POST, &format!("{base}/messages/"), Some(author))
            .set_json(json!({ "content": "", "attachment_ids": [attachment_id] }))
    );
    assert_eq!(status, StatusCode::OK, "{posted}");
    let expected = json!([{
        "id": attachment_id,
        "file_name": "Compte rendu été.pdf",
        "content_type": "application/pdf",
        "size_bytes": 2048
    }]);
    assert_eq!(posted["message"]["attachments"], expected);
    let message_id = posted["id"].as_u64().unwrap();

    // The other member reads it with the message and downloads it.
    let (status, history) =
        send_json!(app, request(Method::GET, &format!("{base}/"), Some(reader)));
    assert_eq!(status, StatusCode::OK);
    let message = history["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == json!(message_id))
        .unwrap();
    assert_eq!(message["attachments"], expected);
    let download_uri = format!("{base}/attachments/{attachment_id}/");
    let (status, download) = send_json!(app, request(Method::GET, &download_uri, Some(reader)));
    assert_eq!(status, StatusCode::OK, "{download}");
    assert_eq!(download["file_name"], "Compte rendu été.pdf");
    assert!(download["url"]
        .as_str()
        .unwrap()
        .starts_with(&format!("{STORAGE}/messages/{chat_id}/")));

    // Someone outside the chat gets the 404 of an unknown chat, an administrator outside it 403.
    let (status, _) = send!(app, request(Method::GET, &download_uri, Some(outsider)));
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send!(
        app,
        request(Method::GET, &download_uri, Some(admin_id().await))
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send!(
        app,
        request(
            Method::POST,
            &format!("{base}/attachments/"),
            Some(outsider)
        )
        .set_json(pdf("a.pdf", 10))
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A member who leaves no longer downloads it.
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("{base}/users/{reader}/"),
            Some(reader)
        )
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send!(app, request(Method::GET, &download_uri, Some(reader)));
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Once the message is deleted, the file is gone for everyone.
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("{base}/messages/{message_id}/"),
            Some(author)
        )
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = send!(app, request(Method::GET, &download_uri, Some(author)));
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, "Unknown attachment.");
}

#[actix_web::test]
async fn mair_1321_a_file_stays_in_its_chat_with_its_uploader_and_is_named_once() {
    let (state, sse) = states().await;
    let (mock, storage) = storage();
    let app = storage_app!(state, sse, storage);
    let db = get_fixture_db().await;
    let author = plain_user(&db).await;
    let member = plain_user(&db).await;
    let (_, chat) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/", Some(author))
            .set_json(json!({ "name": "First", "members": [author, member] }))
    );
    let (_, other) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/", Some(author))
            .set_json(json!({ "name": "Second", "members": [author, member] }))
    );
    let chat_id = chat["id"].as_u64().unwrap();
    let other_id = other["id"].as_u64().unwrap();
    let (_, upload) = send_json!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat_id}/attachments/"),
            Some(author)
        )
        .set_json(pdf("plan.pdf", 100))
    );
    let id = upload["id"].as_u64().unwrap();
    let post = |chat: u64, user: u64, ids: Value| {
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat}/messages/"),
            Some(user),
        )
        .set_json(json!({ "content": "Voici", "attachment_ids": ids }))
    };

    // Not received yet.
    let (status, body) = send!(app, post(chat_id, author, json!([id])));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("was not received"), "{body}");
    // Received with another size than signed.
    mock.receive(upload["upload_url"].as_str().unwrap(), 99);
    let (status, body) = send!(app, post(chat_id, author, json!([id])));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    mock.receive(upload["upload_url"].as_str().unwrap(), 100);

    // Another member, another chat, an unknown id: refused, nothing posted.
    for (chat, user, ids) in [
        (chat_id, member, json!([id])),
        (other_id, author, json!([id])),
        (chat_id, author, json!([id + 1000])),
    ] {
        let (status, body) = send!(app, post(chat, user, ids));
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("not a pending upload"), "{body}");
    }
    let (_, history) = send_json!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat_id}/"),
            Some(author)
        )
    );
    assert_eq!(
        history["messages"].as_array().unwrap().len(),
        0,
        "nothing was posted"
    );

    // Its uploader names it once.
    let (status, _) = send!(app, post(chat_id, author, json!([id])));
    assert_eq!(status, StatusCode::OK);
    let (status, body) = send!(app, post(chat_id, author, json!([id])));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("not a pending upload"), "{body}");

    // A pending file is nobody's download.
    let (_, pending) = send_json!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat_id}/attachments/"),
            Some(author)
        )
        .set_json(pdf("brouillon.pdf", 5))
    );
    let pending_id = pending["id"].as_u64().unwrap();
    let (status, _) = send!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat_id}/attachments/{pending_id}/"),
            Some(author)
        )
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Nor a file of another chat read through this one.
    let (status, _) = send!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{other_id}/attachments/{id}/"),
            Some(author)
        )
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn mair_1321_uploads_out_of_bounds_and_a_missing_storage_are_refused() {
    let (state, sse) = states().await;
    let (_, storage) = storage();
    let app = storage_app!(state, sse, storage);
    let db = get_fixture_db().await;
    let author = plain_user(&db).await;
    let (_, chat) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/", Some(author))
            .set_json(json!({ "name": "Bounds", "members": [author] }))
    );
    let uri = format!("/api/v1/chats/{}/attachments/", chat["id"]);
    for body in [
        json!({ "file_name": "page.html", "content_type": "text/html", "size_bytes": 10 }),
        pdf("gros.pdf", 25 * 1024 * 1024 + 1),
        pdf("vide.pdf", 0),
        pdf(" ", 10),
    ] {
        let (status, answer) = send!(
            app,
            request(Method::POST, &uri, Some(author)).set_json(body.clone())
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
    }

    // The same API without storage: attachments answer 503, plain messages still work.
    let (state, sse) = states().await;
    let bare = test_app!(state, sse);
    let (status, _) = send!(
        bare,
        request(Method::POST, &uri, Some(author)).set_json(pdf("a.pdf", 1))
    );
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let messages = format!("/api/v1/chats/{}/messages/", chat["id"]);
    let (status, _) = send!(
        bare,
        request(Method::POST, &messages, Some(author))
            .set_json(json!({ "content": "x", "attachment_ids": [1] }))
    );
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = send!(
        bare,
        request(Method::POST, &messages, Some(author))
            .set_json(json!({ "content": "sans fichier" }))
    );
    assert_eq!(status, StatusCode::OK);
}
