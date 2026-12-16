//! MAIR-810: the passkeys (WebAuthn) of a signed-in agent, end to end on the real routes with a
//! software authenticator: registration, listing, renaming, deletion, ownership, the instance
//! policy and the security e-mails. Signing in with a passkey belongs to the authentication API.

use crate::common::fake_resend;
use crate::common::sessions::CreateSessionQueryView;
use crate::common::{core_db_url, get_raw_pool};
use actix_web::{http::StatusCode, test, web, App};
use base64::{engine::general_purpose, Engine as _};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use core_api::passkeys::Passkeys;
use core_api::second_factor::{code_for_step, now_unix, step_at, SecretCipher};
use core_api::session_jwt::generate_session_jwt;
use data_encoding::BASE32_NOPAD;
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;
use mairie360_api_lib::test_setup::redis_setup::get_shared_redis;
use mairie360_api_lib::{password::hash_password, security::JwtMiddleware, state::AppState};
use serde_json::{json, Value};
use serial_test::serial;
use sqlx::{PgPool, Row};
use uuid::Uuid;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_rs::prelude::{CreationChallengeResponse, Url};

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

const PASSWORD: &str = "Correct!Pass123";
const RP_ID: &str = "localhost";
const ORIGIN: &str = "https://localhost";

/// Same wiring as `main.rs`; `$passkeys` is an `Option<web::Data<Passkeys>>`.
macro_rules! init_app {
    ($state:expr, $passkeys:expr) => {{
        init_app!(
            $state,
            $passkeys,
            crate::common::password_check::password_check().await
        )
    }};
    ($state:expr, $passkeys:expr, $checker:expr) => {{
        let app = App::new()
            .app_data($state.clone())
            .app_data($checker)
            .app_data(web::Data::new(
                SecretCipher::from_base64(&general_purpose::STANDARD.encode([3u8; 32])).unwrap(),
            ))
            .app_data(fake_resend::account_emails());
        let app = match &$passkeys {
            Some(passkeys) => app.app_data(passkeys.clone()),
            None => app,
        };
        test::init_service(
            app.service(
                web::scope("/api")
                    .wrap(actix_web::middleware::from_fn(session_guard))
                    .wrap(JwtMiddleware)
                    .configure(config),
            ),
        )
        .await
    }};
}

macro_rules! json_of {
    ($app:expr, $req:expr) => {{
        match test::try_call_service(&$app, $req.to_request()).await {
            Ok(resp) => {
                let status = resp.status();
                let headers = resp.headers().clone();
                let bytes = test::read_body(resp).await;
                let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                (status, headers, body)
            }
            Err(err) => (
                err.as_response_error().status_code(),
                actix_web::http::header::HeaderMap::new(),
                Value::Null,
            ),
        }
    }};
}

struct Env {
    state: web::Data<AppState>,
    passkeys: Option<web::Data<Passkeys>>,
    raw: PgPool,
}

async fn env() -> Env {
    std::sync::LazyLock::force(&INIT);
    let host = crate::common::own_db_url().await;
    let redis = get_shared_redis().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let raw = get_raw_pool(host).await;
    // A new instance refuses passkeys: the administrator allows them.
    sqlx::query("UPDATE two_factor_policy SET passkey_allowed = true")
        .execute(&raw)
        .await
        .unwrap();
    Env {
        state,
        passkeys: Some(web::Data::new(Passkeys::new(RP_ID, ORIGIN).unwrap())),
        raw,
    }
}

async fn create_account(raw: &PgPool) -> (i32, String) {
    let email = format!("passkey.{}@example.com", Uuid::new_v4());
    let id: i32 = sqlx::query(
        "INSERT INTO users (first_name, last_name, email, password, phone_number, status, \
         first_connect, is_archived) \
         VALUES ('Pass', 'Key', $1, $2, '0612345678', 'active', false, false) RETURNING id",
    )
    .bind(&email)
    .bind(hash_password(PASSWORD).unwrap())
    .fetch_one(raw)
    .await
    .unwrap()
    .get("id");
    (id, email)
}

async fn bearer(user_id: u64) -> (&'static str, String) {
    let session_id = Uuid::new_v4();
    CreateSessionQueryView::with_id(
        session_id,
        user_id,
        &core_api::refresh_token::hash(&format!("pk_{}", Uuid::new_v4())),
        "any_device",
        std::net::IpAddr::from([0, 0, 0, 0]),
    )
    .open()
    .await
    .unwrap();
    let jwt = generate_session_jwt(user_id, session_id, "").unwrap();
    ("Authorization", format!("Bearer {jwt}"))
}

/// The proof the registration asks for: the current password of the account.
fn reverification() -> Value {
    json!({ "current_password": PASSWORD })
}

fn post(uri: &str, body: &Value) -> test::TestRequest {
    test::TestRequest::post().uri(uri).set_json(body)
}

/// The software authenticator cannot hold resident keys (it answers `NotSupported`), unlike the browsers
/// the options are meant for: the test lowers that one requirement, the rest is left as sent.
fn for_software_authenticator(options: &Value) -> CreationChallengeResponse {
    let mut options = options.clone();
    options["publicKey"]["authenticatorSelection"]["residentKey"] = json!("preferred");
    options["publicKey"]["authenticatorSelection"]["requireResidentKey"] = json!(false);
    serde_json::from_value(options).unwrap()
}

fn origin() -> Url {
    Url::parse(ORIGIN).unwrap()
}

/// The browser registers a passkey on `device`: options, authenticator, answer. Returns the
/// status and body of the final call.
macro_rules! register {
    ($app:expr, $device:expr, $auth:expr, $label:expr) => {{
        let (status, _, body) = json_of!(
            $app,
            post("/api/v1/user/me/passkeys/options/", &reverification()).insert_header($auth.clone())
        );
        assert_eq!(status, StatusCode::OK, "registration options: {body}");
        let options = for_software_authenticator(&body["options"]);
        let credential = $device.do_registration(origin(), options).unwrap();
        json_of!(
            $app,
            post(
                "/api/v1/user/me/passkeys/",
                &json!({ "label": $label, "credential": credential })
            )
            .insert_header($auth.clone())
        )
    }};
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_810_register_list_and_delete_a_passkey() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (id, email) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let mut device = SoftPasskey::new(true);

    let (status, _, body) = register!(app, device, auth, "Town hall laptop");
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["label"], "Town hall laptop");
    assert_eq!(body["last_used_at"], Value::Null);
    let passkey_id = body["id"].as_i64().unwrap();
    assert!(
        body.get("passkey").is_none() && body.get("credential").is_none(),
        "the key is never returned"
    );
    let sent = fake_resend::sent_to(&email);
    assert_eq!(sent.len(), 1, "the agent is told about the new passkey");

    let (status, _, list) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/passkeys/")
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"].as_i64(), Some(passkey_id));
    assert!(list[0].get("passkey").is_none());

    // Deleting it: 204, an e-mail, and the passkey is gone.
    let (status, _, _) = json_of!(
        app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/user/me/passkeys/{passkey_id}/"))
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(fake_resend::sent_to(&email).len(), 2);
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM user_passkeys WHERE user_id = $1")
        .bind(id)
        .fetch_one(&env.raw)
        .await
        .unwrap();
    assert_eq!(stored, 0);
    let (_, _, list) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/passkeys/")
            .insert_header(auth.clone())
    );
    assert_eq!(list, json!([]));
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_810_a_passkey_of_another_account_cannot_be_deleted_and_stays_private() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (owner, _) = create_account(&env.raw).await;
    let (other, _) = create_account(&env.raw).await;
    let owner_auth = bearer(u64::try_from(owner).unwrap()).await;
    let other_auth = bearer(u64::try_from(other).unwrap()).await;
    let mut device = SoftPasskey::new(true);
    let (_, _, body) = register!(app, device, owner_auth, "Mine");
    let passkey_id = body["id"].as_i64().unwrap();

    let (status, _, _) = json_of!(
        app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/user/me/passkeys/{passkey_id}/"))
            .insert_header(other_auth.clone())
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, _, list) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/passkeys/")
            .insert_header(other_auth)
    );
    assert_eq!(list, json!([]));
    let (_, _, list) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/passkeys/")
            .insert_header(owner_auth)
    );
    assert_eq!(list.as_array().unwrap().len(), 1, "still there");
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_810_a_registration_challenge_is_read_once_and_needs_a_start() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let mut device = SoftPasskey::new(true);

    // No registration started.
    let (_, _, body) = json_of!(
        app,
        post("/api/v1/user/me/passkeys/options/", &reverification()).insert_header(auth.clone())
    );
    let options = for_software_authenticator(&body["options"]);
    let credential = device.do_registration(origin(), options).unwrap();
    let answer = json!({ "label": "Phone", "credential": credential });
    let (first, _, _) = json_of!(
        app,
        post("/api/v1/user/me/passkeys/", &answer).insert_header(auth.clone())
    );
    assert_eq!(first, StatusCode::CREATED);
    let (replayed, _, _) = json_of!(
        app,
        post("/api/v1/user/me/passkeys/", &answer).insert_header(auth.clone())
    );
    assert_eq!(replayed, StatusCode::BAD_REQUEST, "the challenge is burnt");

    // An empty label is a 400 before anything is verified.
    let (status, _, _) = json_of!(
        app,
        post(
            "/api/v1/user/me/passkeys/",
            &json!({ "label": "  ", "credential": answer["credential"] })
        )
        .insert_header(auth)
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_810_passkeys_answer_503_without_webauthn_configuration() {
    let env = env().await;
    let none: Option<web::Data<Passkeys>> = None;
    let app = init_app!(env.state, none);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;

    let (status, _, _) = json_of!(
        app,
        post("/api/v1/user/me/passkeys/options/", &reverification()).insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    // And the administrator cannot allow passkeys nothing can serve.
    let admin = bearer(u64::try_from(*ADMIN_ID.get().unwrap()).unwrap()).await;
    let (status, _, _) = json_of!(
        app,
        test::TestRequest::put()
            .uri("/api/v1/admin/two-factor-policy")
            .set_json(json!({
                "required": false, "totp_allowed": true,
                "passkey_allowed": true, "backup_codes_allowed": true
            }))
            .insert_header(admin)
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_810_the_policy_gates_passkeys_and_the_administrator_may_allow_them() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let admin = bearer(u64::try_from(*ADMIN_ID.get().unwrap()).unwrap()).await;

    sqlx::query("UPDATE two_factor_policy SET passkey_allowed = false")
        .execute(&env.raw)
        .await
        .unwrap();
    let (status, _, _) = json_of!(
        app,
        post("/api/v1/user/me/passkeys/options/", &reverification()).insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _, body) = json_of!(
        app,
        test::TestRequest::put()
            .uri("/api/v1/admin/two-factor-policy")
            .set_json(json!({
                "required": false, "totp_allowed": true,
                "passkey_allowed": true, "backup_codes_allowed": true
            }))
            .insert_header(admin)
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["passkey_allowed"], json!(true));
    let (status, _, _) = json_of!(
        app,
        post("/api/v1/user/me/passkeys/options/", &reverification()).insert_header(auth)
    );
    assert_eq!(status, StatusCode::OK);
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_810_a_passkey_is_registered_from_any_front_of_the_relying_party() {
    let env = env().await;
    // Registered from the settings front, used from the login front: both origins of one `rpId`
    // are accepted at registration.
    let passkeys = Some(web::Data::new(
        Passkeys::new(
            "localhost",
            "https://login.localhost, https://settings.localhost",
        )
        .unwrap(),
    ));
    let app = init_app!(env.state, passkeys);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let mut device = SoftPasskey::new(true);

    let (_, _, body) = json_of!(
        app,
        post("/api/v1/user/me/passkeys/options/", &reverification()).insert_header(auth.clone())
    );
    let options = for_software_authenticator(&body["options"]);
    let credential = device
        .do_registration(Url::parse("https://settings.localhost").unwrap(), options)
        .unwrap();
    let (status, _, _) = json_of!(
        app,
        post(
            "/api/v1/user/me/passkeys/",
            &json!({ "label": "Phone", "credential": credential })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::CREATED);
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_810_the_passkey_manager_is_kept_and_listed_when_known() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;

    // The software authenticator gives no known AAGUID: the passkey has no manager name.
    let mut device = SoftPasskey::new(true);
    let (status, _, body) = register!(app, device, auth, "Laptop");
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["provider"], Value::Null);

    // A name deduced at registration is stored and listed (the AAGUID lookup itself is unit-tested).
    sqlx::query(
        "INSERT INTO user_passkeys (user_id, credential_id, passkey, label, provider) \
         VALUES ($1, '\\x0a0b'::bytea, '{}'::jsonb, 'Phone', 'Google Password Manager')",
    )
    .bind(id)
    .execute(&env.raw)
    .await
    .unwrap();
    let (status, _, list) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/passkeys/")
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK);
    let providers: Vec<&Value> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|p| &p["provider"])
        .collect();
    assert_eq!(providers, [&Value::Null, &json!("Google Password Manager")]);
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_810_registration_options_require_a_discoverable_credential() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;

    // The sign-in names no account: a passkey that is not discoverable could never be offered.
    let (_, _, options) = json_of!(
        app,
        post("/api/v1/user/me/passkeys/options/", &reverification()).insert_header(auth)
    );
    let selection = &options["options"]["publicKey"]["authenticatorSelection"];
    assert_eq!(selection["residentKey"], json!("required"), "{options}");
    assert_eq!(selection["requireResidentKey"], json!(true), "{options}");
    assert_eq!(
        selection["userVerification"],
        json!("required"),
        "{options}"
    );
    assert!(
        selection.get("authenticatorAttachment").is_none(),
        "any password manager"
    );
}

// MAIR-811: the Login screen registers the passkey, then saves the name the agent keeps (the passkey
// manager by default).
#[actix_web::test]
#[serial(fake_resend)]
async fn mair_811_rename_a_passkey() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (owner, email) = create_account(&env.raw).await;
    let (other, _) = create_account(&env.raw).await;
    let owner_auth = bearer(u64::try_from(owner).unwrap()).await;
    let other_auth = bearer(u64::try_from(other).unwrap()).await;
    let mut device = SoftPasskey::new(true);
    let (status, _, created) = register!(app, device, owner_auth, "Passkey");
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let passkey_id = created["id"].as_i64().unwrap();
    let mails = fake_resend::sent_to(&email).len();

    let rename = |auth: (&'static str, String), id: String, body: Value| {
        test::TestRequest::patch()
            .uri(&format!("/api/v1/user/me/passkeys/{id}/"))
            .insert_header(auth)
            .set_json(body)
    };

    // The owner renames it: the new label (trimmed), the rest unchanged, no e-mail.
    let (status, _, body) = json_of!(
        app,
        rename(
            owner_auth.clone(),
            passkey_id.to_string(),
            json!({ "label": "  Ordinateur de la mairie  " })
        )
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"].as_i64(), Some(passkey_id));
    assert_eq!(body["label"], "Ordinateur de la mairie");
    assert_eq!(body["created_at"], created["created_at"]);
    assert_eq!(body["provider"], created["provider"]);
    assert!(body.get("passkey").is_none(), "the key is never returned");
    assert_eq!(
        fake_resend::sent_to(&email).len(),
        mails,
        "renaming sends no e-mail"
    );
    let (_, _, list) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/passkeys/")
            .insert_header(owner_auth.clone())
    );
    assert_eq!(list[0]["label"], "Ordinateur de la mairie");

    // Another account gets the same 404 as for an unknown passkey, and changes nothing.
    let (status, _, _) = json_of!(
        app,
        rename(
            other_auth,
            passkey_id.to_string(),
            json!({ "label": "Volée" })
        )
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = json_of!(
        app,
        rename(
            owner_auth.clone(),
            "999999999".to_string(),
            json!({ "label": "Inconnue" })
        )
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A blank, too long or control-character label and a non numeric id are 400.
    for label in [json!("   "), json!("x".repeat(101)), json!("a\u{0}b")] {
        let (status, _, _) = json_of!(
            app,
            rename(
                owner_auth.clone(),
                passkey_id.to_string(),
                json!({ "label": label })
            )
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}");
    }
    let (status, _, _) = json_of!(
        app,
        rename(
            owner_auth.clone(),
            "abc".to_string(),
            json!({ "label": "Ordinateur" })
        )
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, _, list) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/passkeys/")
            .insert_header(owner_auth)
    );
    assert_eq!(
        list[0]["label"], "Ordinateur de la mairie",
        "the refused renames changed nothing"
    );
}

const OPTIONS: &str = "/api/v1/user/me/passkeys/options/";

// The ceremonies live in the Redis every test shares, keyed by user id (`passkey_register/<id>`),
// and every test's database is a copy of one template, so the first account of each test has the
// same id. A test that starts a registration therefore runs in the serial group of the other
// passkey tests, or it replaces or spends their challenge.

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_1286_a_session_jwt_alone_never_starts_a_passkey_registration() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;

    for (body, expected) in [
        (json!({}), StatusCode::BAD_REQUEST),
        (
            json!({ "current_password": PASSWORD, "code": "123456" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "current_password": "Wrong!Pass123" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        // The account has no second factor: a code proves nothing.
        (
            json!({ "code": "123456" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (status, _, _) = json_of!(app, post(OPTIONS, &body).insert_header(auth.clone()));
        assert_eq!(status, expected, "{body}");
    }
    let (status, _, _) = json_of!(
        app,
        test::TestRequest::post()
            .uri(OPTIONS)
            .insert_header(auth.clone())
    );
    // No body and no `Content-Type`: refused before the handler (`400` up to actix-web 4.20,
    // `415` since 4.22); either way nothing is started.
    assert!(status.is_client_error(), "no body at all: {status}");

    // No ceremony was started by a refused proof: an answer registers nothing.
    let (status, _, _) = json_of!(
        app,
        post(
            "/api/v1/user/me/passkeys/",
            &json!({ "label": "Stolen", "credential": {
                "id": "AAAA", "rawId": "AAAA", "type": "public-key",
                "response": { "attestationObject": "AAAA", "clientDataJSON": "AAAA" }
            } })
        )
        .insert_header(auth.clone())
    );
    assert_ne!(status, StatusCode::CREATED);
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_passkeys WHERE user_id = $1")
        .bind(id)
        .fetch_one(&env.raw)
        .await
        .unwrap();
    assert_eq!(stored, 0);
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_1286_an_unanswered_password_check_starts_nothing() {
    let env = env().await;
    let app = init_app!(
        env.state,
        env.passkeys,
        crate::common::password_check::unavailable_password_check()
    );
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;

    let (status, _, _) = json_of!(app, post(OPTIONS, &reverification()).insert_header(auth));
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[actix_web::test]
#[serial(fake_resend)]
async fn mair_1286_a_totp_code_starts_the_registration_once() {
    let env = env().await;
    let app = init_app!(env.state, env.passkeys);
    let (id, _) = create_account(&env.raw).await;
    let user_id = u64::try_from(id).unwrap();
    let auth = bearer(user_id).await;

    let (status, _, setup) = json_of!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/2fa/setup/")
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK, "{setup}");
    let secret = BASE32_NOPAD
        .decode(setup["secret"].as_str().unwrap().as_bytes())
        .unwrap();
    let (status, _, confirmed) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/confirm/",
            &json!({ "code": code_for_step(&secret, step_at(now_unix())) })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK, "{confirmed}");

    // MAIR-1286: the factor was enrolled during this very session, which a session JWT alone can
    // do on an account without one, so its code proves nothing more than the session. Refused
    // before the code is checked: its step is not spent.
    let code = json!({ "code": code_for_step(&secret, step_at(now_unix()) + 1) });
    let (status, _, body) = json_of!(app, post(OPTIONS, &code).insert_header(auth.clone()));
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    // A token without session cannot tell when the factor was enrolled: password only.
    let unbound = mairie360_api_lib::test_setup::http_setup::authorization(user_id);
    let (status, _, body) = json_of!(app, post(OPTIONS, &code).insert_header(unbound));
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    // A session opened after the factor was enabled accepts its code, once.
    let later = bearer(user_id).await;
    let (status, _, body) = json_of!(app, post(OPTIONS, &code).insert_header(later.clone()));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["options"]["publicKey"]["challenge"].is_string());

    // The step is spent: the same code does not prove anything a second time.
    let (status, _, _) = json_of!(app, post(OPTIONS, &code).insert_header(later));
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}
