//! MAIR-1322: an administrator uploads the PDF or the video of a new content. The API signs a
//! `PUT` URL (`POST /api/v1/admin/elearning/uploads/`), the browser sends the file to the bucket,
//! then the formation names the key on the content; the API checks the file was sent and a learner
//! opens it through the usual presigned view URL.

use std::sync::atomic::Ordering;

use actix_web::http::StatusCode;
use actix_web::test::{self, TestRequest};
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;
use serde_json::{json, Value};

use crate::endpoints::{jwt_for, TestContext, PRESIGNED_UPLOAD_URL, PRESIGNED_URL};
use crate::queries::fixtures::{create_user, enrol};
use crate::{init_app, status_of};

fn admin() -> String {
    jwt_for(*ADMIN_ID.get().expect("seeded admin"))
}

fn sign(body: Value) -> TestRequest {
    TestRequest::post()
        .uri("/api/v1/admin/elearning/uploads/")
        .insert_header(("Authorization", admin()))
        .set_json(body)
}

fn course_with(files: Value) -> Value {
    json!({ "name": "Formation avec fichiers", "modules": [{ "name": "Module 1", "files": files }] })
}

#[actix_web::test]
async fn mair_1322_an_admin_uploads_a_pdf_and_a_video_that_a_learner_opens() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);

    let mut keys = Vec::new();
    for (file_type, name, content_type, size) in [
        ("pdf", "Guide RGPD.pdf", "application/pdf", 482_133_u64),
        ("video", "intro.mp4", "video/mp4", 20_000_000_u64),
    ] {
        let req = sign(json!({
            "file_type": file_type, "file_name": name, "content_type": content_type, "size_bytes": size
        }))
        .to_request();
        let response = test::call_service(&app, req).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let body: Value = test::read_body_json(response).await;
        let key = body["upload_key"].as_str().expect("upload_key").to_string();
        assert!(
            key.starts_with(&format!("formations/{file_type}/")),
            "{key}"
        );
        assert_eq!(body["upload_url"], format!("{PRESIGNED_UPLOAD_URL}{key}"));
        assert_eq!(body["method"], "PUT");
        assert_eq!(body["headers"]["Content-Type"], content_type);
        assert!(body["expires_in_seconds"].as_u64().unwrap() > 0);
        // The signature is bound to the type and the size announced.
        assert_eq!(
            ctx.storage.uploads.lock().unwrap().last().cloned(),
            Some((key.clone(), content_type.to_string(), size))
        );
        // The browser sends the file.
        ctx.storage
            .objects
            .lock()
            .unwrap()
            .insert(key.clone(), size);
        keys.push(key);
    }
    assert!(keys[0].ends_with("/Guide_RGPD.pdf"), "{}", keys[0]);

    let req = TestRequest::post()
        .uri("/api/v1/admin/elearning/formations/")
        .insert_header(("Authorization", admin()))
        .set_json(course_with(json!([
            { "title": "Guide", "file_type": "pdf", "upload_key": keys[0], "duration_seconds": 600 },
            { "title": "Introduction", "file_type": "video", "upload_key": keys[1] }
        ])))
        .to_request();
    let response = test::call_service(&app, req).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created: Value = test::read_body_json(response).await;
    let course = created["id"].as_i64().expect("id");

    let learner = create_user(ctx.db()).await;
    enrol(ctx.db(), learner, i32::try_from(course).unwrap()).await;
    let req = TestRequest::get()
        .uri(&format!("/api/v1/formations/{course}/"))
        .insert_header(("Authorization", jwt_for(learner)))
        .to_request();
    let formation: Value = test::call_and_read_body_json(&app, req).await;
    let module = formation["modules"][0]["id"].as_i64().expect("module");
    let req = TestRequest::get()
        .uri(&format!("/api/v1/formations/{course}/{module}/"))
        .insert_header(("Authorization", jwt_for(learner)))
        .to_request();
    let files: Value = test::call_and_read_body_json(&app, req).await;
    let files = files["files"].as_array().expect("files").clone();
    assert_eq!(files.len(), 2, "{files:?}");
    assert_eq!(files[0]["file_name"], "Guide_RGPD.pdf");
    assert_eq!(files[0]["file_size_bytes"], 482_133);
    // The object key is never exposed to the learner.
    assert!(!Value::Array(files.clone())
        .to_string()
        .contains("formations/pdf/"));

    for (file, key) in files.iter().zip(&keys) {
        let id = file["id"].as_i64().expect("file id");
        let req = TestRequest::get()
            .uri(&format!("/api/v1/formations/{course}/{module}/{id}/"))
            .insert_header(("Authorization", jwt_for(learner)))
            .to_request();
        let body: Value = test::call_and_read_body_json(&app, req).await;
        assert_eq!(body["url"], PRESIGNED_URL, "{body}");
        assert_eq!(ctx.storage.calls.lock().unwrap().last(), Some(key));
    }
}

#[actix_web::test]
async fn mair_1322_the_upload_signature_is_admin_only_and_bounded() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let agent = create_user(ctx.db()).await;
    let valid = json!({
        "file_type": "pdf", "file_name": "a.pdf", "content_type": "application/pdf", "size_bytes": 10
    });

    let req = TestRequest::post()
        .uri("/api/v1/admin/elearning/uploads/")
        .set_json(valid.clone());
    assert_eq!(status_of!(app, req), StatusCode::UNAUTHORIZED);
    let req = TestRequest::post()
        .uri("/api/v1/admin/elearning/uploads/")
        .insert_header(("Authorization", jwt_for(agent)))
        .set_json(valid.clone());
    assert_eq!(status_of!(app, req), StatusCode::FORBIDDEN);

    for (body, field) in [
        (
            json!({ "file_type": "audio", "file_name": "a.mp3", "content_type": "audio/mpeg", "size_bytes": 10 }),
            "file_type",
        ),
        (
            json!({ "file_type": "link", "file_name": "a", "content_type": "text/html", "size_bytes": 10 }),
            "file_type",
        ),
        (
            json!({ "file_type": "pdf", "file_name": "...", "content_type": "application/pdf", "size_bytes": 10 }),
            "file_name",
        ),
        (
            json!({ "file_type": "pdf", "file_name": "a.pdf", "content_type": "text/html", "size_bytes": 10 }),
            "content_type",
        ),
        (
            json!({ "file_type": "video", "file_name": "a.pdf", "content_type": "application/pdf", "size_bytes": 10 }),
            "content_type",
        ),
        (
            json!({ "file_type": "pdf", "file_name": "a.pdf", "content_type": "application/pdf", "size_bytes": 0 }),
            "size_bytes",
        ),
        (
            json!({ "file_type": "pdf", "file_name": "a.pdf", "content_type": "application/pdf", "size_bytes": 52_428_801 }),
            "size_bytes",
        ),
        (
            json!({ "file_type": "video", "file_name": "a.mp4", "content_type": "video/mp4", "size_bytes": 524_288_001 }),
            "size_bytes",
        ),
    ] {
        let response = test::call_service(&app, sign(body.clone()).to_request()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        let text = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        assert!(text.contains(&format!("`{field}`")), "{body}: {text}");
    }
    assert!(ctx.storage.uploads.lock().unwrap().is_empty());

    // A storage that cannot sign answers 502.
    ctx.storage.broken.store(true, Ordering::SeqCst);
    assert_eq!(status_of!(app, sign(valid)), StatusCode::BAD_GATEWAY);
}

#[actix_web::test]
async fn mair_1322_a_formation_only_takes_a_sent_file_of_its_own_type() {
    let ctx = TestContext::new().await;
    let app = init_app!(ctx);
    let response = test::call_service(
        &app,
        sign(json!({
            "file_type": "pdf", "file_name": "a.pdf", "content_type": "application/pdf", "size_bytes": 10
        }))
        .to_request(),
    )
    .await;
    let signed: Value = test::read_body_json(response).await;
    let key = signed["upload_key"].as_str().unwrap().to_string();
    let create = |files: Value| {
        TestRequest::post()
            .uri("/api/v1/admin/elearning/formations/")
            .insert_header(("Authorization", admin()))
            .set_json(course_with(files))
    };
    // Not sent yet: 400 naming the field (checked before the transaction opens).
    let response = test::call_service(
        &app,
        create(json!([{ "title": "Guide", "file_type": "pdf", "upload_key": key }])).to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let text = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
    assert!(text.contains("modules[0].files[0].upload_key"), "{text}");

    ctx.storage.objects.lock().unwrap().insert(key.clone(), 10);
    for (files, field) in [
        // A pdf key on a video content.
        (
            json!([{ "title": "V", "file_type": "video", "upload_key": key }]),
            "modules[0].files[0].upload_key",
        ),
        // A key on a content that is not a stored file.
        (
            json!([{ "title": "Q", "file_type": "quiz", "upload_key": key }]),
            "modules[0].files[0].upload_key",
        ),
        // A forged key outside the uploads.
        (
            json!([{ "title": "G", "file_type": "pdf", "upload_key": "s3/secret-key" }]),
            "modules[0].files[0].upload_key",
        ),
        // A new pdf without its file.
        (
            json!([{ "title": "G", "file_type": "pdf" }]),
            "modules[0].files[0].file_type",
        ),
        // A document cannot be created, even with a key.
        (
            json!([{ "title": "D", "file_type": "document" }]),
            "modules[0].files[0].file_type",
        ),
    ] {
        let response = test::call_service(&app, create(files.clone()).to_request()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{files}");
        let text = String::from_utf8(test::read_body(response).await.to_vec()).unwrap();
        assert!(text.contains(field), "{files}: {text}");
    }

    // The storage cannot be read: 502 (before the transaction opens).
    ctx.storage.broken.store(true, Ordering::SeqCst);
    let req = create(json!([{ "title": "Guide", "file_type": "pdf", "upload_key": key }]));
    assert_eq!(status_of!(app, req), StatusCode::BAD_GATEWAY);
}
