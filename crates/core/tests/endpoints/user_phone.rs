//! Phone numbers (MAIR-480): a country and a number, validated against the numbering plan of
//! the country, cleared with `null` or `""`, read back in E.164.

use crate::common::{core_db_url, get_pool, users::create_user, users::unique_marker};
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};
use serde_json::{json, Value};

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // Same values as `sessions_refresh`: both modules run in the same test binary.
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

const ME: &str = "/api/v1/user/me/";
const ADMIN_USERS: &str = "/api/v1/admin/users/";

/// Same mounting as `main.rs`.
macro_rules! init_app {
    ($state:expr) => {
        test::init_service(
            App::new()
                .app_data($state.clone())
                .app_data(crate::common::password_check::password_check().await)
                .service(
                    web::scope("/api")
                        .wrap(actix_web::middleware::from_fn(session_guard))
                        .wrap(JwtMiddleware)
                        .configure(config),
                ),
        )
        .await
    };
}

macro_rules! send {
    ($app:expr, $req:expr) => {{
        let resp = test::call_service(&$app, $req.to_request()).await;
        let status = resp.status();
        let body = test::read_body(resp).await;
        (status, String::from_utf8_lossy(&body).to_string())
    }};
}

fn bearer(user_id: i32, role: &str) -> (&'static str, String) {
    (
        "Authorization",
        format!(
            "Bearer {}",
            generate_jwt(&user_id.to_string(), role).unwrap()
        ),
    )
}

#[tokio::test]
async fn profile_phone_is_set_read_in_e164_and_cleared() {
    std::sync::LazyLock::force(&INIT);
    let state = web::Data::new(AppState::new(String::new(), core_db_url().await).await);
    let pool = get_pool().await;
    let app = init_app!(state);
    let user = create_user(&pool, "Phone", &unique_marker("phone")).await;
    let auth = bearer(user, "user");

    let patch = |body: Value| {
        test::TestRequest::patch()
            .uri(ME)
            .insert_header(auth.clone())
            .set_json(body)
    };
    let read = || async {
        let (status, body) = send!(
            app,
            test::TestRequest::get().uri(ME).insert_header(auth.clone())
        );
        assert_eq!(status, StatusCode::OK, "{body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        (body["phone"].clone(), body["phone_country"].clone())
    };

    // National format with its country.
    let (status, body) = send!(
        app,
        patch(json!({ "phone": "06 12 34 56 78", "phone_country": "FR" }))
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read().await, (json!("+33612345678"), json!("FR")));

    // MAIR-1418: a national number without its country is read as French.
    let (status, body) = send!(app, patch(json!({ "phone": "06 11 22 33 44" })));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read().await, (json!("+33611223344"), json!("FR")));

    // International number in E.164, no country needed.
    let (status, body) = send!(app, patch(json!({ "phone": "+32 470 12 34 56" })));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read().await, (json!("+32470123456"), json!("BE")));

    // Another field alone keeps the phone.
    let (status, body) = send!(app, patch(json!({ "first_name": "Renamed" })));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read().await, (json!("+32470123456"), json!("BE")));

    // `null` clears it.
    let (status, body) = send!(app, patch(json!({ "phone": null })));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read().await, (Value::Null, Value::Null));

    // `""` clears it too.
    let (status, body) = send!(
        app,
        patch(json!({ "phone": "0798765432", "phone_country": "FR" }))
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read().await, (json!("+33798765432"), json!("FR")));
    let (status, body) = send!(app, patch(json!({ "phone": "" })));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read().await, (Value::Null, Value::Null));
}

#[tokio::test]
async fn invalid_profile_phones_answer_400_and_change_nothing() {
    std::sync::LazyLock::force(&INIT);
    let state = web::Data::new(AppState::new(String::new(), core_db_url().await).await);
    let pool = get_pool().await;
    let app = init_app!(state);
    let user = create_user(&pool, "Phone", &unique_marker("phone_400")).await;
    let auth = bearer(user, "user");
    let (status, body) = send!(
        app,
        test::TestRequest::patch()
            .uri(ME)
            .insert_header(auth.clone())
            .set_json(json!({ "phone": "0612345678", "phone_country": "FR" }))
    );
    assert_eq!(status, StatusCode::OK, "{body}");

    for (body, field) in [
        (json!({ "phone": "0612", "phone_country": "FR" }), "phone"),
        (json!({ "phone": "020 7946 0958" }), "phone"),
        (
            json!({ "phone": "0612345678", "phone_country": "France" }),
            "phone_country",
        ),
        (
            json!({ "phone": "0612345678", "phone_country": "fr" }),
            "phone_country",
        ),
        (json!({ "phone_country": "BE" }), "phone_country"),
        (
            json!({ "phone": "06 12 34 56 7a", "phone_country": "FR" }),
            "phone",
        ),
        (
            json!({ "phone": "../../etc/passwd", "phone_country": "FR" }),
            "phone",
        ),
        (
            json!({ "phone": "0".repeat(33), "phone_country": "FR" }),
            "phone",
        ),
    ] {
        let (status, answer) = send!(
            app,
            test::TestRequest::patch()
                .uri(ME)
                .insert_header(auth.clone())
                .set_json(&body)
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert!(
            answer.starts_with(&format!("Invalid `{field}`")),
            "{body}: {answer}"
        );
    }

    let (_, body) = send!(app, test::TestRequest::get().uri(ME).insert_header(auth));
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["phone"], "+33612345678");
}

#[tokio::test]
async fn admin_creates_and_clears_a_phone() {
    std::sync::LazyLock::force(&INIT);
    let state = web::Data::new(AppState::new(String::new(), core_db_url().await).await);
    let app = init_app!(state);
    let admin = bearer(1, "admin");
    let email = format!("{}@example.com", unique_marker("admin_phone"));

    let create = |body: Value| {
        test::TestRequest::post()
            .uri(ADMIN_USERS)
            .insert_header(admin.clone())
            .set_json(body)
    };
    let base = json!({
        "first_name": "Claire",
        "last_name": "Martin",
        "email": email,
        "password": "MotDePasse!123",
    });
    let with = |extra: Value| {
        let mut body = base.clone();
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };

    // MAIR-1418 (ATP F2): the administration form sends a French national number without
    // its country; it is read as French and stored `FR` / `611223344`.
    let (status, body) = send!(app, create(with(json!({ "phone_number": "0611223344" }))));
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    let id = created["id"].as_i64().unwrap();
    let (status, body) = send!(
        app,
        test::TestRequest::get()
            .uri(&format!("{ADMIN_USERS}{id}/"))
            .insert_header(admin.clone())
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let user: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(user["user"]["phone_number"], "+33611223344", "{user}");
    assert_eq!(user["user"]["phone_country"], "FR", "{user}");
    // The edit form sends the national number again, still without its country.
    let (status, body) = send!(
        app,
        test::TestRequest::patch()
            .uri(&format!("{ADMIN_USERS}{id}/"))
            .insert_header(admin.clone())
            .set_json(json!({ "phone_number": "07 98 76 54 32" }))
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    // A national number of another country still needs it.
    let (status, body) = send!(
        app,
        test::TestRequest::patch()
            .uri(&format!("{ADMIN_USERS}{id}/"))
            .insert_header(admin.clone())
            .set_json(json!({ "phone_number": "020 7946 0958" }))
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = send!(
        app,
        test::TestRequest::patch()
            .uri(&format!("{ADMIN_USERS}{id}/"))
            .insert_header(admin.clone())
            .set_json(json!({ "phone_number": "+262 692 12 34 56", "phone_country": "FR" }))
    );
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = send!(
        app,
        test::TestRequest::get()
            .uri(&format!("{ADMIN_USERS}?search={email}"))
            .insert_header(admin.clone())
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let list: Value = serde_json::from_str(&body).unwrap();
    let row = &list["users"][0];
    // The number's own country is stored, not the one picked.
    assert_eq!(row["phone_number"], "+262692123456");
    assert_eq!(row["phone_country"], "RE");
    assert_eq!(row["id"].as_i64(), Some(id));

    let (status, body) = send!(
        app,
        test::TestRequest::patch()
            .uri(&format!("{ADMIN_USERS}{id}/"))
            .insert_header(admin.clone())
            .set_json(json!({ "phone_number": null }))
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send!(
        app,
        test::TestRequest::get()
            .uri(&format!("{ADMIN_USERS}{id}/"))
            .insert_header(admin)
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let user: Value = serde_json::from_str(&body).unwrap();
    assert!(user["user"]["phone_number"].is_null(), "{user}");
    assert!(user["user"]["phone_country"].is_null(), "{user}");
}
