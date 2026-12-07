//! Who may not call what: every refusal of the routes, checked through the real middleware.

use actix_web::http::{Method, StatusCode};
use serde_json::json;

use super::harness::{admin_id, request, states};
use crate::common::{get_fixture_db, plain_user};

#[actix_web::test]
async fn every_api_route_requires_a_valid_jwt() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);

    for (method, uri) in [
        (Method::GET, "/api/v1/chats/"),
        (Method::POST, "/api/v1/chats/"),
        (Method::POST, "/api/v1/chats/direct/"),
        (Method::GET, "/api/v1/chats/ws"),
        (Method::GET, "/api/v1/chats/1/"),
        (Method::DELETE, "/api/v1/chats/1/"),
        (Method::POST, "/api/v1/chats/1/messages/"),
        (Method::PATCH, "/api/v1/chats/1/messages/1/"),
        (Method::DELETE, "/api/v1/chats/1/messages/1/"),
        (Method::POST, "/api/v1/chats/1/read/"),
        (Method::GET, "/api/v1/chats/1/users/"),
        (Method::POST, "/api/v1/chats/1/users/"),
        (Method::DELETE, "/api/v1/chats/1/users/1/"),
        (Method::POST, "/api/v1/chats/1/messages/1/reactions/"),
        (
            Method::DELETE,
            "/api/v1/chats/1/messages/1/reactions/?emoji=x",
        ),
        (Method::GET, "/api/v1/chats/1/search/?q=x"),
        (Method::GET, "/api/v1/chats/1/mention-groups/"),
    ] {
        let (status, _) = send!(app, request(method.clone(), uri, None));
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
        let (status, _) = send!(
            app,
            request(method.clone(), uri, None).insert_header(("Authorization", "Bearer not.a.jwt"))
        );
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri} (forged)");
    }
}

/// A chat of `creator` and `member` with one message of each; returns (chat, creator's message,
/// member's message).
macro_rules! seeded_chat {
    ($app:expr, $creator:expr, $member:expr) => {{
        let (_, body) = send_json!(
            $app,
            request(Method::POST, "/api/v1/chats/", Some($creator))
                .set_json(json!({ "name": "Astreinte", "members": [$member] }))
        );
        let chat_id = body["id"].as_u64().unwrap();
        let mut ids = Vec::new();
        for author in [$creator, $member] {
            let (_, body) = send_json!(
                $app,
                request(Method::POST, &format!("/api/v1/chats/{chat_id}/messages/"), Some(author))
                    .set_json(json!({ "content": "Message" }))
            );
            ids.push(body["id"].as_u64().unwrap());
        }
        (chat_id, ids[0], ids[1])
    }};
}

#[actix_web::test]
async fn outsiders_get_the_same_404_as_for_an_unknown_chat() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let (creator, member, outsider) = (
        plain_user(&db).await,
        plain_user(&db).await,
        plain_user(&db).await,
    );
    let (chat, message, _) = seeded_chat!(app, creator, member);

    let calls = [
        (Method::GET, format!("/api/v1/chats/{chat}/"), None),
        (Method::DELETE, format!("/api/v1/chats/{chat}/"), None),
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/messages/"),
            Some(json!({ "content": "Intrus" })),
        ),
        (
            Method::PATCH,
            format!("/api/v1/chats/{chat}/messages/{message}/"),
            Some(json!({ "content": "Intrus" })),
        ),
        (
            Method::DELETE,
            format!("/api/v1/chats/{chat}/messages/{message}/"),
            None,
        ),
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/read/"),
            Some(json!({ "readUntilMessageId": message })),
        ),
        (Method::GET, format!("/api/v1/chats/{chat}/users/"), None),
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/users/"),
            Some(json!({ "users_id": [outsider] })),
        ),
        (
            Method::DELETE,
            format!("/api/v1/chats/{chat}/users/{member}/"),
            None,
        ),
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/messages/{message}/reactions/"),
            Some(json!({ "emoji": "👍" })),
        ),
        (
            Method::DELETE,
            format!("/api/v1/chats/{chat}/messages/{message}/reactions/?emoji=%F0%9F%91%8D"),
            None,
        ),
        (
            Method::GET,
            format!("/api/v1/chats/{chat}/search/?q=Message"),
            None,
        ),
        (
            Method::GET,
            format!("/api/v1/chats/{chat}/mention-groups/"),
            None,
        ),
    ];
    for (method, uri, body) in calls {
        for target in [
            uri.clone(),
            uri.replacen(&chat.to_string(), "2147483000", 1),
        ] {
            let mut call = request(method.clone(), &target, Some(outsider));
            if let Some(body) = &body {
                call = call.set_json(body);
            }
            let (status, _) = send!(app, call);
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {target}");
        }
    }

    // Nothing was changed by the refused calls.
    let (_, body) = send_json!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat}/users/"),
            Some(creator)
        )
    );
    assert_eq!(body["users"].as_array().unwrap().len(), 2);
    let (_, body) = send_json!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat}/"),
            Some(creator)
        )
    );
    assert_eq!(body["messages"].as_array().unwrap().len(), 2);
}

#[actix_web::test]
async fn url_encoded_chat_id_is_checked_like_the_plain_one() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let (creator, member, outsider) = (
        plain_user(&db).await,
        plain_user(&db).await,
        plain_user(&db).await,
    );
    let (chat, _, _) = seeded_chat!(app, creator, member);
    // Every digit percent-encoded: `12` → `%31%32`.
    let encoded: String = chat
        .to_string()
        .bytes()
        .map(|b| format!("%{b:02X}"))
        .collect();

    let (status, _) = send!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{encoded}/"),
            Some(outsider)
        )
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{encoded}/"),
            Some(member)
        )
    );
    assert_eq!(status, StatusCode::OK);
}

#[actix_web::test]
async fn members_only_manage_themselves_and_their_own_messages() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let (creator, member, outsider) = (
        plain_user(&db).await,
        plain_user(&db).await,
        plain_user(&db).await,
    );
    let (chat, creators_message, _) = seeded_chat!(app, creator, member);

    let forbidden = [
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/users/"),
            Some(json!({ "users_id": [outsider] })),
        ),
        (
            Method::DELETE,
            format!("/api/v1/chats/{chat}/users/{creator}/"),
            None,
        ),
        (Method::DELETE, format!("/api/v1/chats/{chat}/"), None),
        (
            Method::PATCH,
            format!("/api/v1/chats/{chat}/messages/{creators_message}/"),
            Some(json!({ "content": "Réécrit" })),
        ),
        (
            Method::DELETE,
            format!("/api/v1/chats/{chat}/messages/{creators_message}/"),
            None,
        ),
    ];
    for (method, uri, body) in forbidden {
        let mut call = request(method.clone(), &uri, Some(member));
        if let Some(body) = body {
            call = call.set_json(body);
        }
        let (status, _) = send!(app, call);
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
    }

    // A member who left can no longer post nor read.
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat}/users/{member}/"),
            Some(member)
        )
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat}/messages/"),
            Some(member)
        )
        .set_json(json!({ "content": "Encore là ?" }))
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The creator who left loses the management rights too.
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat}/users/{creator}/"),
            Some(creator)
        )
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat}/users/"),
            Some(creator)
        )
        .set_json(json!({ "users_id": [outsider] }))
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn administrators_moderate_but_do_not_take_part() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let (creator, member) = (plain_user(&db).await, plain_user(&db).await);
    let admin = admin_id().await;
    let (chat, message, _) = seeded_chat!(app, creator, member);

    let (status, body) = send!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat}/messages/"),
            Some(admin)
        )
        .set_json(json!({ "content": "Bonjour" }))
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("Administrators"));

    let (status, _) = send!(
        app,
        request(
            Method::PATCH,
            &format!("/api/v1/chats/{chat}/messages/{message}/"),
            Some(admin)
        )
        .set_json(json!({ "content": "Réécrit" }))
    );
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat}/users/"),
            Some(admin)
        )
    );
    assert_eq!(status, StatusCode::OK);
}

#[actix_web::test]
async fn ids_from_another_chat_are_refused() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let (author, other) = (plain_user(&db).await, plain_user(&db).await);
    let (chat_a, _, _) = seeded_chat!(app, author, other);
    let (_, message_b, _) = seeded_chat!(app, author, other);

    // The author of `message_b` is a member of both chats: only the chat of the path counts.
    let (status, body) = send!(
        app,
        request(
            Method::PATCH,
            &format!("/api/v1/chats/{chat_a}/messages/{message_b}/"),
            Some(author)
        )
        .set_json(json!({ "content": "Mauvaise conversation" }))
    );
    // A message that is not one of the chat is unknown there: `404`, like `DELETE` below (MAIR-1172).
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, "Unknown message.");
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat_a}/messages/{message_b}/"),
            Some(author)
        )
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat_a}/read/"),
            Some(author)
        )
        .set_json(json!({ "readUntilMessageId": message_b }))
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat_a}/messages/"),
            Some(author)
        )
        .set_json(json!({ "content": "Réponse", "citation": message_b }))
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// MAIR-1172: editing a message that the chat does not hold answers `404 Unknown message.`, as for
/// `DELETE`, whether it never existed or was deleted; `400` stays for a body the API refuses.
#[actix_web::test]
async fn mair_1172_editing_an_unknown_message_answers_404() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let (author, other) = (plain_user(&db).await, plain_user(&db).await);
    let (chat, message, _) = seeded_chat!(app, author, other);
    let edit = |id: u64, content: &str| {
        request(
            Method::PATCH,
            &format!("/api/v1/chats/{chat}/messages/{id}/"),
            Some(author),
        )
        .set_json(json!({ "content": content }))
    };

    let (status, body) = send!(app, edit(999_999_999, "Personne"));
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::NOT_FOUND, "Unknown message.")
    );

    let (status, _) = send!(app, edit(message, ""));
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a blank content stays a 400"
    );

    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat}/messages/{message}/"),
            Some(author)
        )
    );
    assert!(status.is_success());
    let (status, body) = send!(app, edit(message, "Trop tard"));
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::NOT_FOUND, "Unknown message.")
    );
}

#[actix_web::test]
async fn invalid_bodies_are_refused_before_any_write() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let user = plain_user(&db).await;

    for body in [
        json!({ "name": "a".repeat(151), "members": [] }),
        json!({ "name": "Doublons", "members": [user, user] }),
        json!({ "name": "Inconnu", "members": [2147483000] }),
        json!({ "name": "Hors borne", "members": [4294967297u64] }),
        json!({ "members": [] }),
    ] {
        let (status, _) = send!(
            app,
            request(Method::POST, "/api/v1/chats/", Some(user)).set_json(&body)
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }

    let (_, body) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/", Some(user))
            .set_json(json!({ "name": "", "members": [] }))
    );
    let chat = body["id"].as_u64().unwrap();
    for (method, uri, body) in [
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/messages/"),
            json!({ "content": "   " }),
        ),
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/messages/"),
            json!({ "content": "a".repeat(5001) }),
        ),
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/read/"),
            json!({ "readUntilMessageId": 0 }),
        ),
        (
            Method::POST,
            format!("/api/v1/chats/{chat}/users/"),
            json!({ "users_id": [] }),
        ),
    ] {
        let (status, _) = send!(
            app,
            request(method.clone(), &uri, Some(user)).set_json(&body)
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri} {body}");
    }
    let (status, _) = send!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat}/?limit=101"),
            Some(user)
        )
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// MAIR-422: `as i32` wrapped `chat + 2^32` around to `chat`, so a member could reach their chat
/// through an alias. Out-of-range ids now saturate and match no row.
#[actix_web::test]
async fn out_of_range_ids_do_not_alias_another_row() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let (creator, member) = (plain_user(&db).await, plain_user(&db).await);
    let (chat, message, _) = seeded_chat!(app, creator, member);
    let chat_alias = chat + (1u64 << 32);
    let message_alias = message + (1u64 << 63);

    for (method, uri) in [
        (Method::GET, format!("/api/v1/chats/{chat_alias}/")),
        (Method::GET, format!("/api/v1/chats/{chat_alias}/users/")),
        (
            Method::DELETE,
            format!("/api/v1/chats/{chat}/users/{}/", member + (1u64 << 32)),
        ),
    ] {
        let (status, _) = send!(app, request(method.clone(), &uri, Some(member)));
        assert_ne!(status, StatusCode::OK, "{method} {uri}");
        assert_ne!(status, StatusCode::NO_CONTENT, "{method} {uri}");
    }
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat}/messages/{message_alias}/"),
            Some(creator)
        )
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Nothing was removed through an alias.
    let (_, body) = send_json!(
        app,
        request(Method::GET, &format!("/api/v1/chats/{chat}/"), Some(member))
    );
    assert_eq!(body["messages"].as_array().unwrap().len(), 2);
    let (_, body) = send_json!(
        app,
        request(
            Method::GET,
            &format!("/api/v1/chats/{chat}/users/"),
            Some(member)
        )
    );
    assert_eq!(body["users"].as_array().unwrap().len(), 2);
}

/// MAIR-478: the participants of a direct chat never change, and its creator does not own it.
#[actix_web::test]
async fn direct_chat_keeps_its_two_participants() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let (alice, bob, carol) = (
        plain_user(&db).await,
        plain_user(&db).await,
        plain_user(&db).await,
    );
    let admin = admin_id().await;
    let (_, body) = send_json!(
        app,
        request(Method::POST, "/api/v1/chats/direct/", Some(alice))
            .set_json(json!({ "contact_id": bob }))
    );
    let chat = body["id"].as_u64().unwrap();

    {
        let user = alice;
        let (status, body) = send!(
            app,
            request(
                Method::POST,
                &format!("/api/v1/chats/{chat}/users/"),
                Some(user)
            )
            .set_json(json!({ "users_id": [carol] }))
        );
        assert_eq!(status, StatusCode::CONFLICT, "{user}: {body}");
        let (status, _) = send!(
            app,
            request(
                Method::DELETE,
                &format!("/api/v1/chats/{chat}/users/{bob}/"),
                Some(user)
            )
        );
        assert_eq!(status, StatusCode::FORBIDDEN, "{user}");
    }
    // MAIR-1310: an administrator who is not a participant does not even see it.
    let (status, _) = send!(
        app,
        request(
            Method::POST,
            &format!("/api/v1/chats/{chat}/users/"),
            Some(admin)
        )
        .set_json(json!({ "users_id": [carol] }))
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat}/users/{bob}/"),
            Some(admin)
        )
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Its creator may not delete it for both; an administrator may (moderation).
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat}/"),
            Some(alice)
        )
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send!(
        app,
        request(
            Method::DELETE,
            &format!("/api/v1/chats/{chat}/"),
            Some(admin)
        )
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[actix_web::test]
async fn direct_chat_needs_another_known_agent() {
    let (state, sse) = states().await;
    let app = test_app!(state, sse);
    let db = get_fixture_db().await;
    let alice = plain_user(&db).await;

    for (body, expected) in [
        (json!({ "contact_id": alice }), "oneself"),
        (json!({ "contact_id": i32::MAX }), "unknown user"),
        (json!({ "contact_id": 0 }), "contact_id"),
        (json!({ "contact_id": i32::MAX as u64 + 1 }), "contact_id"),
        (json!({}), "contact_id"),
    ] {
        let (status, message) = send!(
            app,
            request(Method::POST, "/api/v1/chats/direct/", Some(alice)).set_json(body.clone())
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(message.contains(expected), "{body}: {message}");
    }
}
