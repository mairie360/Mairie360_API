//! MAIR-757: the password policy (CNIL 2022) on every route that sets a password. A password of
//! fewer than 12 characters, a commonly used one, or one containing the account's first name,
//! last name or the local part of its e-mail address (restored by MAIR-1201) answers `400` naming
//! the rule; the one-time tokens stay usable after a
//! refusal so the agent can try again.

use crate::common::{core_db_url, get_pool, users::create_user, users::unique_marker};
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use mairie360_api_lib::jwt_manager::generate_jwt;
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};
use serde_json::{json, Value};
use uuid::Uuid;

/// A password every rule accepts (and one containing the last name « Rivoire »), kept in constants so
/// the JSON bodies below carry no literal value after a `password` key (Gitleaks `generic-api-key`).
const COMPLIANT: &str = "Ecole-Jardin-Pont-2026";
const WITH_LAST_NAME: &str = "Rivoire-Mairie-2026";

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

macro_rules! init_app {
    ($state:expr) => {
        test::init_service(
            App::new().app_data($state.clone()).service(
                web::scope("/api")
                    .wrap(actix_web::middleware::from_fn(session_guard))
                    .wrap(JwtMiddleware)
                    .configure(config),
            ),
        )
        .await
    };
}

macro_rules! call {
    ($app:expr, $req:expr) => {{
        let resp = test::call_service(&$app, $req.to_request()).await;
        let status = resp.status();
        let body = String::from_utf8_lossy(&test::read_body(resp).await).into_owned();
        (status, body)
    }};
}

fn admin_bearer() -> (&'static str, String) {
    std::sync::LazyLock::force(&INIT);
    let admin = ADMIN_ID.get().expect("seeded admin");
    let token = generate_jwt(&admin.to_string(), "admin").unwrap();
    ("Authorization", format!("Bearer {token}"))
}

fn create(email: &str, password: &str) -> test::TestRequest {
    test::TestRequest::post()
        .uri("/api/v1/admin/users/")
        .insert_header(admin_bearer())
        .set_json(json!({
            "first_name": "Camille",
            "last_name": "Lefebvre",
            "email": email,
            "password": password,
        }))
}

#[tokio::test]
async fn mair_757_account_creation_names_the_broken_rule() {
    std::sync::LazyLock::force(&INIT);
    let state = web::Data::new(
        AppState::new("redis://127.0.0.1:6379".to_string(), core_db_url().await).await,
    );
    let app = init_app!(state);
    let email = format!(
        "camille.lefebvre.{}@mairie.example.com",
        Uuid::new_v4().simple()
    );

    for (password, rule) in [
        ("Velo-2026-x", "at least 12 characters"),
        ("Unbelievable", "commonly used password"),
        ("Lefebvre-Mairie-2026", "last name"),
        ("CAMILLE-velo-2026", "first name"),
    ] {
        let (status, body) = call!(app, create(&email, password));
        assert_eq!(status, StatusCode::BAD_REQUEST, "{password}: {body}");
        assert!(body.contains(rule), "{password}: {body}");
    }
    let (status, body) = call!(app, create(&email, COMPLIANT));
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

/// MAIR-1201: the local part of the e-mail address is refused again, whatever its case. The local
/// part holds neither the first name nor the last name, so the e-mail rule is the one named.
#[tokio::test]
async fn mair_1201_account_creation_refuses_the_email_local_part() {
    std::sync::LazyLock::force(&INIT);
    let state = web::Data::new(
        AppState::new("redis://127.0.0.1:6379".to_string(), core_db_url().await).await,
    );
    let app = init_app!(state);
    let local = unique_marker("accueil");
    let email = format!("{local}@mairie.example.com");

    for password in [
        format!("Clef_{local}_2026"),
        format!("{}-Velo", local.to_uppercase()),
    ] {
        let (status, body) = call!(app, create(&email, &password));
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("e-mail address"), "{body}");
    }
    // The domain alone is not part of the rule.
    let (status, body) = call!(app, create(&email, "Velo-mairie.example.com"));
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn mair_757_administrator_reset_applies_the_policy() {
    std::sync::LazyLock::force(&INIT);
    let state = web::Data::new(
        AppState::new("redis://127.0.0.1:6379".to_string(), core_db_url().await).await,
    );
    let app = init_app!(state);
    let marker = unique_marker("admin");
    let user = create_user(&get_pool().await, "Isidore", &marker).await;
    let set = |password: &str| {
        test::TestRequest::patch()
            .uri(&format!("/api/v1/admin/users/{user}/password"))
            .insert_header(admin_bearer())
            .set_json(json!({ "new_password": password }))
    };

    // An e-mail whose local part holds neither name, so that the e-mail rule is the one named.
    let local = unique_marker("guichet");
    let raw = crate::common::get_raw_pool(crate::common::own_db_url().await).await;
    sqlx::query("UPDATE users SET email = $1 WHERE id = $2")
        .bind(format!("{local}@example.com"))
        .bind(user)
        .execute(&raw)
        .await
        .unwrap();

    for (password, rule) in [
        ("short-pass".to_string(), "at least 12 characters"),
        ("Isidore-Mairie-2026".to_string(), "first name"),
        (
            format!("Clef-{}-2026", local.to_uppercase()),
            "e-mail address",
        ),
    ] {
        let (status, body) = call!(app, set(&password));
        assert_eq!(status, StatusCode::BAD_REQUEST, "{password}: {body}");
        assert!(body.contains(rule), "{password}: {body}");
    }
    let (status, body) = call!(app, set(COMPLIANT));
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    // The account patch checks the identity the account will have: its new last name too.
    let patch = |body: Value| {
        test::TestRequest::patch()
            .uri(&format!("/api/v1/admin/users/{user}/"))
            .insert_header(admin_bearer())
            .set_json(body)
    };
    let (status, body) = call!(
        app,
        patch(json!({ "password": format!("{marker}-Mairie-2026") }))
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("last name"), "{body}");
    let (status, body) = call!(
        app,
        patch(json!({ "last_name": "Rivoire", "password": WITH_LAST_NAME }))
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("last name"), "{body}");
    let (status, _) = call!(
        app,
        test::TestRequest::patch()
            .uri("/api/v1/admin/users/2147483000/password")
            .insert_header(admin_bearer())
            .set_json(json!({ "new_password": COMPLIANT }))
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Review of MAIR-757: the identity rule is checked again inside the transaction that writes the password, on the account
/// row locked until the commit. While that transaction is open, a rename from another connection waits, so the password
/// can never be stored next to an identity it was not checked against.
#[tokio::test]
async fn mair_757_the_identity_check_locks_the_account_until_the_password_is_written() {
    use core_api::endpoints::password_identity::{check_in, IdentityChanges, IdentityCheckError};

    let smart_db = get_pool().await;
    let marker = unique_marker("lock");
    let user = u64::try_from(create_user(&smart_db, "Honorine", &marker).await).unwrap();

    let mut tx = smart_db.begin().await.unwrap();
    let refused = check_in(
        &mut tx,
        user,
        "new_password",
        "Honorine-Mairie-2026",
        IdentityChanges::default(),
    )
    .await;
    assert!(
        matches!(refused, Err(IdentityCheckError::Rejected(_))),
        "{refused:?}"
    );
    check_in(
        &mut tx,
        user,
        "new_password",
        COMPLIANT,
        IdentityChanges::default(),
    )
    .await
    .unwrap();

    let other = sqlx::postgres::PgPool::connect(&core_db_url().await)
        .await
        .unwrap();
    let mut rename = other.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '300ms'")
        .execute(&mut *rename)
        .await
        .unwrap();
    let blocked = sqlx::query("UPDATE users SET last_name = 'Bellerive' WHERE id = $1")
        .bind(i32::try_from(user).unwrap())
        .execute(&mut *rename)
        .await
        .expect_err("the rename must wait for the transaction that checked the identity");
    assert_eq!(
        blocked
            .as_database_error()
            .and_then(|e| e.code())
            .as_deref(),
        Some("55P03"),
        "{blocked}"
    );
    drop(rename);
    tx.rollback().await.unwrap();

    let missing = check_in(
        &mut smart_db.begin().await.unwrap(),
        2_147_483_000,
        "new_password",
        COMPLIANT,
        IdentityChanges::default(),
    )
    .await;
    assert_eq!(missing, Err(IdentityCheckError::UnknownUser));
}
