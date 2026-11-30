//! MAIR-805 / MAIR-808: the second factor (TOTP and backup codes) of a signed-in agent, end to end
//! on the real routes: enrolment, backup codes, disabling, administrator reset and the instance
//! policy. The second step of the sign-in belongs to the authentication API.

use crate::common::core_db_url;
use crate::common::get_raw_pool;
use crate::common::password_check::password_check;
use crate::common::sessions::CreateSessionQueryView;
use actix_web::{http::StatusCode, test, web, App};
use base64::{engine::general_purpose, Engine as _};
use core_api::database::second_factor::{
    ConfirmTotpQueryView, DeleteTotpQueryView, LockActiveTotpQueryView, UseTotpStepQueryView,
    Written,
};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use core_api::second_factor::{code_for_step, now_unix, step_at, SecretCipher};
use core_api::session_jwt::generate_session_jwt;
use data_encoding::BASE32_NOPAD;
use mairie360_api_lib::database::error::DbError;
use mairie360_api_lib::error::ApiLibError;
use mairie360_api_lib::jwt_manager::is_session_revoked;
use mairie360_api_lib::test_setup::queries_setup::ADMIN_ID;
use mairie360_api_lib::test_setup::redis_setup::get_shared_redis;
use mairie360_api_lib::{password::hash_password, security::JwtMiddleware, state::AppState};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

const PASSWORD: &str = "Correct!Pass123";

/// Same wiring as `main.rs`, with the cipher of the second factor registered.
macro_rules! init_app {
    ($state:expr, $cipher:expr) => {
        test::init_service(
            App::new()
                .app_data($state.clone())
                .app_data($cipher.clone())
                .app_data(password_check().await)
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

struct Env {
    state: web::Data<AppState>,
    cipher: web::Data<SecretCipher>,
    raw: PgPool,
}

async fn env() -> Env {
    std::sync::LazyLock::force(&INIT);
    let host = crate::common::own_db_url().await;
    let redis = get_shared_redis().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let cipher = web::Data::new(
        SecretCipher::from_base64(&general_purpose::STANDARD.encode([9u8; 32])).unwrap(),
    );
    Env {
        state,
        cipher,
        raw: get_raw_pool(host).await,
    }
}

/// Inserts an account with `PASSWORD` and returns `(id, email)`.
async fn create_account(raw: &PgPool) -> (i32, String) {
    let email = format!("twofactor.{}@example.com", Uuid::new_v4());
    let id: i32 = sqlx::query(
        "INSERT INTO users (first_name, last_name, email, password, phone_number, status, \
         first_connect, is_archived) \
         VALUES ('Second', 'Factor', $1, $2, '0612345678', 'active', false, false) RETURNING id",
    )
    .bind(&email)
    .bind(hash_password(PASSWORD).unwrap())
    .fetch_one(raw)
    .await
    .unwrap()
    .get("id");
    (id, email)
}

/// Opens a session for `user_id` as the sign-in does and returns its `Authorization` header.
async fn bearer(user_id: u64) -> (&'static str, String) {
    let session_id = Uuid::new_v4();
    CreateSessionQueryView::with_id(
        session_id,
        user_id,
        &core_api::refresh_token::hash(&format!("2fa_{}", Uuid::new_v4())),
        "any_device",
        std::net::IpAddr::from([0, 0, 0, 0]),
    )
    .open()
    .await
    .unwrap();
    let jwt = generate_session_jwt(user_id, session_id, "").unwrap();
    ("Authorization", format!("Bearer {jwt}"))
}

fn post(uri: &str, body: &Value) -> test::TestRequest {
    test::TestRequest::post().uri(uri).set_json(body)
}

fn totp_now(secret_base32: &str) -> String {
    let secret = BASE32_NOPAD.decode(secret_base32.as_bytes()).unwrap();
    code_for_step(&secret, step_at(now_unix()))
}

/// Whether `user_id` has an active second factor.
async fn factor_is_on(raw: &PgPool, user_id: i32) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM user_totp WHERE user_id = $1 AND confirmed_at IS NOT NULL)",
    )
    .bind(user_id)
    .fetch_one(raw)
    .await
    .unwrap()
}

macro_rules! json_of {
    ($app:expr, $req:expr) => {{
        match test::try_call_service(&$app, $req.to_request()).await {
            Ok(resp) => {
                let status = resp.status();
                let headers = resp.headers().clone();
                let bytes = test::read_body(resp).await;
                let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                (
                    status,
                    headers,
                    body,
                    String::from_utf8_lossy(&bytes).to_string(),
                )
            }
            // A guard (`JwtMiddleware`, `session_guard`) refuses with an error, not a response.
            Err(err) => (
                err.as_response_error().status_code(),
                actix_web::http::header::HeaderMap::new(),
                Value::Null,
                err.to_string(),
            ),
        }
    }};
}

/// Enrols the account (setup + confirm) and returns `(base32 secret, backup codes)`.
macro_rules! enrol {
    ($app:expr, $auth:expr) => {{
        let (secret, codes, _) = enrol_full!($app, $auth);
        (secret, codes)
    }};
}

/// Same as `enrol!`, plus the code that confirmed the enrolment (the one the step spends).
macro_rules! enrol_full {
    ($app:expr, $auth:expr) => {{
        let (status, _, body, _) = json_of!(
            $app,
            test::TestRequest::post()
                .uri("/api/v1/user/me/2fa/setup/")
                .insert_header($auth.clone())
        );
        assert_eq!(status, StatusCode::OK);
        let secret = body["secret"].as_str().unwrap().to_string();
        let confirm_code = totp_now(&secret);
        let (status, _, body, _) = json_of!(
            $app,
            post("/api/v1/user/me/2fa/confirm/", &json!({ "code": confirm_code }))
                .insert_header($auth.clone())
        );
        assert_eq!(status, StatusCode::OK);
        let codes: Vec<String> = body["backup_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap().to_string())
            .collect();
        (secret, codes, confirm_code)
    }};
}

#[actix_web::test]
async fn enrolment_gives_ten_backup_codes_and_turns_the_factor_on() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;

    let (status, _, body, _) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/2fa/")
            .insert_header(auth.clone())
    );
    assert_eq!(
        (status, body["enabled"].clone()),
        (StatusCode::OK, json!(false))
    );

    let (status, _, setup, _) = json_of!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/2fa/setup/")
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK);
    let secret = setup["secret"].as_str().unwrap();
    assert!(setup["otpauth_uri"].as_str().unwrap().contains(secret));

    // Pending: not active yet, a wrong code keeps it pending.
    let (status, ..) = json_of!(
        app,
        post("/api/v1/user/me/2fa/confirm/", &json!({ "code": "000000" }))
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, _, body, _) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/2fa/")
            .insert_header(auth.clone())
    );
    assert_eq!(body["enabled"], json!(false));

    let (status, _, body, _) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/confirm/",
            &json!({ "code": totp_now(secret) })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["backup_codes"].as_array().unwrap().len(), 10);

    let (_, _, body, _) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/2fa/")
            .insert_header(auth.clone())
    );
    assert_eq!(
        body,
        json!({ "enabled": true, "backup_codes_remaining": 10 })
    );

    // Active: a new enrolment is refused until it is disabled.
    let (status, ..) = json_of!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/2fa/setup/")
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::CONFLICT);

    // The secret is sealed in the database, never in clear.
    let sealed: Vec<u8> = sqlx::query("SELECT secret_encrypted FROM user_totp WHERE user_id = $1")
        .bind(id)
        .fetch_one(&env.raw)
        .await
        .unwrap()
        .get("secret_encrypted");
    let clear = BASE32_NOPAD.decode(secret.as_bytes()).unwrap();
    assert!(!sealed.windows(clear.len()).any(|w| w == clear.as_slice()));
}

#[actix_web::test]
async fn disabling_needs_the_password_and_a_code() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let (_, codes) = enrol!(app, auth);

    let (status, ..) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/disable/",
            &json!({ "password": "Wrong!Pass123", "code": codes[0] })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, ..) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/disable/",
            &json!({ "password": PASSWORD, "code": "000000" })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        factor_is_on(&env.raw, id).await,
        "still protected after the refusals"
    );

    let (status, ..) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/disable/",
            &json!({ "password": PASSWORD, "code": codes[2] })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!factor_is_on(&env.raw, id).await, "password only again");
    let remaining: i64 =
        sqlx::query("SELECT count(*) AS n FROM user_backup_codes WHERE user_id = $1")
            .bind(id)
            .fetch_one(&env.raw)
            .await
            .unwrap()
            .get("n");
    assert_eq!(remaining, 0);
}

#[actix_web::test]
async fn regenerating_the_backup_codes_invalidates_the_old_ones() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let (_, old) = enrol!(app, auth);

    let (status, _, body, _) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/backup-codes/",
            &json!({ "code": old[0] })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK);
    let new = body["backup_codes"].as_array().unwrap();
    assert_eq!(new.len(), 10);

    // The former codes stopped working, the new ones do: checked where a code is asked here.
    let (status, ..) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/disable/",
            &json!({ "password": PASSWORD, "code": old[1] })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, ..) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/disable/",
            &json!({ "password": PASSWORD, "code": new[0] })
        )
        .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[actix_web::test]
async fn an_administrator_reset_removes_the_factor_and_closes_the_sessions() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let uid = u64::try_from(id).unwrap();
    let auth = bearer(uid).await;
    enrol!(app, auth);

    let admin = bearer(u64::try_from(*ADMIN_ID.get().unwrap()).unwrap()).await;
    let (status, ..) = json_of!(
        app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/admin/users/{id}/2fa"))
            .insert_header(admin.clone())
    );
    assert_eq!(status, StatusCode::NO_CONTENT);

    // The session of the agent is closed, the factor gone.
    let (status, ..) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/user/me/2fa/")
            .insert_header(auth)
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!factor_is_on(&env.raw, id).await);

    // Idempotent for a user without a factor, 404 for an unknown one, 403 for a non-admin.
    let (status, ..) = json_of!(
        app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/admin/users/{id}/2fa"))
            .insert_header(admin.clone())
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, ..) = json_of!(
        app,
        test::TestRequest::delete()
            .uri("/api/v1/admin/users/99999999/2fa")
            .insert_header(admin)
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    let plain = bearer(uid).await;
    let (status, ..) = json_of!(
        app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/admin/users/{id}/2fa"))
            .insert_header(plain)
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[actix_web::test]
async fn the_second_factor_is_off_without_the_encryption_key() {
    std::sync::LazyLock::force(&INIT);
    let host = crate::common::own_db_url().await;
    let redis = get_shared_redis().await;
    let state = web::Data::new(AppState::new(redis.url.clone(), core_db_url().await).await);
    let raw = get_raw_pool(host).await;
    let (id, _) = create_account(&raw).await;
    let app = test::init_service(
        App::new().app_data(state.clone()).service(
            web::scope("/api")
                .wrap(actix_web::middleware::from_fn(session_guard))
                .wrap(JwtMiddleware)
                .configure(config),
        ),
    )
    .await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let (status, ..) = json_of!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/2fa/setup/")
            .insert_header(auth)
    );
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

// ---------------------------------------------------------------------------------------------
// MAIR-808: instance policy (mandatory second factor, allowed modes)
// ---------------------------------------------------------------------------------------------

fn put_policy(
    required: bool,
    totp: bool,
    passkey: bool,
    backup: bool,
    auth: &(&'static str, String),
) -> test::TestRequest {
    test::TestRequest::put()
        .uri("/api/v1/admin/two-factor-policy")
        .set_json(json!({
            "required": required,
            "totp_allowed": totp,
            "passkey_allowed": passkey,
            "backup_codes_allowed": backup
        }))
        .insert_header(auth.clone())
}

#[actix_web::test]
async fn mair_808_the_policy_is_read_and_written_by_administrators_only_and_audited() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let admin_id = u64::try_from(*ADMIN_ID.get().unwrap()).unwrap();
    let admin = bearer(admin_id).await;
    let (uid, _) = create_account(&env.raw).await;
    let plain = bearer(u64::try_from(uid).unwrap()).await;

    let (status, _, body, _) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/admin/two-factor-policy")
            .insert_header(admin.clone())
    );
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (
            &body["required"],
            &body["totp_allowed"],
            &body["passkey_allowed"],
            &body["backup_codes_allowed"],
            &body["updated_by"]
        ),
        (
            &json!(false),
            &json!(true),
            &json!(false),
            &json!(true),
            &Value::Null
        ),
        "a new instance: optional, TOTP and backup codes allowed"
    );

    // An agent can neither read nor write it.
    let (status, ..) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/admin/two-factor-policy")
            .insert_header(plain.clone())
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, ..) = json_of!(app, put_policy(true, true, false, true, &plain));
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, ..) = json_of!(
        app,
        test::TestRequest::get().uri("/api/v1/admin/two-factor-policy")
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Invalid policies are refused: no mode, passkeys not available, unknown mode.
    let (status, ..) = json_of!(app, put_policy(true, false, false, true, &admin));
    assert_eq!(status, StatusCode::BAD_REQUEST, "no mode left");
    let (status, ..) = json_of!(app, put_policy(true, true, true, true, &admin));
    assert_eq!(status, StatusCode::BAD_REQUEST, "passkeys do not exist yet");
    let (status, ..) = json_of!(
        app,
        test::TestRequest::put()
            .uri("/api/v1/admin/two-factor-policy")
            .set_json(json!({
                "required": true, "totp_allowed": true, "passkey_allowed": false,
                "backup_codes_allowed": true, "sms_allowed": true
            }))
            .insert_header(admin.clone())
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "SMS is not a mode");
    let (status, ..) = json_of!(
        app,
        test::TestRequest::put()
            .uri("/api/v1/admin/two-factor-policy")
            .set_json(json!({ "required": true }))
            .insert_header(admin.clone())
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "the whole policy is sent");
    let audited: i64 = sqlx::query("SELECT count(*) FROM two_factor_policy_audit_log")
        .fetch_one(&env.raw)
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 0, "a refused policy leaves no trace");

    let (status, _, body, _) = json_of!(app, put_policy(true, true, false, false, &admin));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["required"], json!(true));
    assert_eq!(body["backup_codes_allowed"], json!(false));
    assert_eq!(body["updated_by"], json!(admin_id));
    let (_, _, again, _) = json_of!(
        app,
        test::TestRequest::get()
            .uri("/api/v1/admin/two-factor-policy")
            .insert_header(admin.clone())
    );
    assert_eq!(again, body, "the write is what the read returns");

    // The change is in the audit log: author, before, after.
    let row = sqlx::query(
        "SELECT action_by, (previous_data ->> 'required')::bool AS before, \
         (new_data ->> 'required')::bool AS after FROM two_factor_policy_audit_log",
    )
    .fetch_one(&env.raw)
    .await
    .unwrap();
    assert_eq!(
        (
            row.get::<Option<i32>, _>("action_by"),
            row.get::<bool, _>("before"),
            row.get::<bool, _>("after")
        ),
        (Some(*ADMIN_ID.get().unwrap()), false, true)
    );
}

// --- Review of MAIR-805 (CodeRabbit on the first pull request): one test per defect fixed. ---

#[actix_web::test]
async fn mair_805_the_step_and_the_confirmation_are_bound_to_the_secret_that_was_checked() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let uid = u64::try_from(id).unwrap();
    let auth = bearer(uid).await;
    let db = env.state.get_smart_db();

    let (status, ..) = json_of!(
        app,
        test::TestRequest::post()
            .uri("/api/v1/user/me/2fa/setup/")
            .insert_header(auth.clone())
    );
    assert_eq!(status, StatusCode::OK);
    let stored: String = sqlx::query_scalar(
        "SELECT encode(secret_encrypted, 'base64') FROM user_totp WHERE user_id = $1",
    )
    .bind(id)
    .fetch_one(&env.raw)
    .await
    .unwrap();
    let other = general_purpose::STANDARD.encode([7u8; 48]);

    // A setup that replaced the pending secret after the code was checked must not be activated.
    let refused = db
        .fetch_one::<Written, _>(&ConfirmTotpQueryView::new(uid, 5, &other))
        .await;
    assert!(matches!(
        refused,
        Err(ApiLibError::Database(DbError::NotFound))
    ));
    db.fetch_one::<Written, _>(&ConfirmTotpQueryView::new(uid, 5, &stored))
        .await
        .expect("the secret that was checked is the one activated");

    // A step spent for another secret (the factor was reset and enrolled again meanwhile) leaves
    // the anti-replay step of the current one alone.
    let refused = db
        .fetch_one::<Written, _>(&UseTotpStepQueryView::new(uid, 9, &other))
        .await;
    assert!(matches!(
        refused,
        Err(ApiLibError::Database(DbError::NotFound))
    ));
    let last: Option<i64> =
        sqlx::query_scalar("SELECT last_used_step FROM user_totp WHERE user_id = $1")
            .bind(id)
            .fetch_one(&env.raw)
            .await
            .unwrap();
    assert_eq!(last, Some(5));
    db.fetch_one::<Written, _>(&UseTotpStepQueryView::new(uid, 9, &stored))
        .await
        .unwrap();
    let replay = db
        .fetch_one::<Written, _>(&UseTotpStepQueryView::new(uid, 9, &stored))
        .await;
    assert!(matches!(
        replay,
        Err(ApiLibError::Database(DbError::NotFound))
    ));
}

#[actix_web::test]
async fn mair_805_a_reset_waits_for_the_login_that_holds_the_factor() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let uid = u64::try_from(id).unwrap();
    let auth = bearer(uid).await;
    enrol!(app, auth);
    let db = env.state.get_smart_db();

    // The second step takes this lock before it writes the session and holds it until commit.
    let mut login = db.begin().await.unwrap();
    login
        .fetch_one::<Written, _>(&LockActiveTotpQueryView::new(uid))
        .await
        .unwrap();
    let reset = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        db.execute(DeleteTotpQueryView::new(uid)),
    )
    .await;
    assert!(
        reset.is_err(),
        "the reset must wait: the session is committed first, then the reset revokes it"
    );
    login.commit().await.unwrap();
    db.execute(DeleteTotpQueryView::new(uid)).await.unwrap();

    // Once the factor is gone the lock finds nothing: the login is refused, no session.
    let mut late = db.begin().await.unwrap();
    let refused = late
        .fetch_one::<Written, _>(&LockActiveTotpQueryView::new(uid))
        .await;
    assert!(matches!(
        refused,
        Err(ApiLibError::Database(DbError::NotFound))
    ));
}

#[actix_web::test]
async fn mair_805_two_regenerations_leave_ten_backup_codes() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let (_, codes) = enrol!(app, auth);

    let (first, second) = tokio::join!(
        async {
            json_of!(
                app,
                post(
                    "/api/v1/user/me/2fa/backup-codes/",
                    &json!({ "code": codes[0] })
                )
                .insert_header(auth.clone())
            )
        },
        async {
            json_of!(
                app,
                post(
                    "/api/v1/user/me/2fa/backup-codes/",
                    &json!({ "code": codes[1] })
                )
                .insert_header(auth.clone())
            )
        }
    );
    for (status, ..) in [&first, &second] {
        assert!(
            // The loser either replaced the winner's codes (200) or found its own code already
            // replaced (400, a refused code on this route).
            *status == StatusCode::OK || *status == StatusCode::BAD_REQUEST,
            "unexpected {status}"
        );
    }
    let usable: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM user_backup_codes WHERE user_id = $1 AND used_at IS NULL",
    )
    .bind(id)
    .fetch_one(&env.raw)
    .await
    .unwrap();
    assert_eq!(usable, 10, "never two sets of codes at once");
}

#[actix_web::test]
async fn mair_805_a_retried_reset_publishes_the_revocations_the_first_one_missed() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let uid = u64::try_from(id).unwrap();
    let auth = bearer(uid).await;
    enrol!(app, auth);

    // A session revoked by an earlier attempt whose publication to Redis failed: closed in the
    // table, absent from the revocation list, and no longer "active" for the revoke query.
    let missed = Uuid::new_v4();
    CreateSessionQueryView::with_id(
        missed,
        uid,
        &core_api::refresh_token::hash(&format!("2fa_{}", Uuid::new_v4())),
        "earlier_attempt",
        std::net::IpAddr::from([0, 0, 0, 0]),
    )
    .open()
    .await
    .unwrap();
    sqlx::query("UPDATE sessions SET revoked_at = now() WHERE id = $1")
        .bind(missed)
        .execute(&env.raw)
        .await
        .unwrap();
    assert!(
        !is_session_revoked(env.state.get_redis(), &missed.to_string())
            .await
            .unwrap()
    );

    let admin = bearer(u64::try_from(*ADMIN_ID.get().unwrap()).unwrap()).await;
    let (status, ..) = json_of!(
        app,
        test::TestRequest::delete()
            .uri(&format!("/api/v1/admin/users/{id}/2fa"))
            .insert_header(admin)
    );
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        is_session_revoked(env.state.get_redis(), &missed.to_string())
            .await
            .unwrap(),
        "the retry publishes the session the first attempt left out"
    );
}

#[actix_web::test]
async fn mair_806_the_account_routes_do_not_tell_a_spent_backup_code_apart() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let (_, codes) = enrol!(app, auth);

    // A sign-in spent the codes (the authentication API marks them, it never deletes them).
    sqlx::query("UPDATE user_backup_codes SET used_at = now() WHERE user_id = $1")
        .bind(id)
        .execute(&env.raw)
        .await
        .unwrap();

    // The account routes refuse it like any code that matches nothing: same status, same body, no hint.
    for path in [
        "/api/v1/user/me/2fa/backup-codes/",
        "/api/v1/user/me/2fa/disable/",
    ] {
        let (status, _, _, spent_text) = json_of!(
            app,
            post(path, &json!({ "password": PASSWORD, "code": codes[0] }))
                .insert_header(auth.clone())
        );
        let (never_status, _, _, never_text) = json_of!(
            app,
            post(path, &json!({ "password": PASSWORD, "code": "zzzz-zzzz" }))
                .insert_header(auth.clone())
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(never_status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            spent_text, never_text,
            "{path}: a spent code gets the generic body"
        );
        assert!(
            !spent_text.to_lowercase().contains("already used"),
            "{path}: {spent_text}"
        );
    }
}

#[actix_web::test]
async fn mair_808_a_mandatory_policy_forbids_turning_the_factor_off() {
    let env = env().await;
    let app = init_app!(env.state, env.cipher);
    let (id, _) = create_account(&env.raw).await;
    let auth = bearer(u64::try_from(id).unwrap()).await;
    let (_, codes) = enrol!(app, auth);
    sqlx::query("UPDATE two_factor_policy SET required = true")
        .execute(&env.raw)
        .await
        .unwrap();

    let (status, ..) = json_of!(
        app,
        post(
            "/api/v1/user/me/2fa/disable/",
            &json!({ "password": PASSWORD, "code": codes[0] })
        )
        .insert_header(auth)
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(factor_is_on(&env.raw, id).await);
}
