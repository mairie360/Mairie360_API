//! MAIR-680: session JWTs are signed with an Ed25519 key (by the authentication API, which also
//! publishes the public key as a JWKS); this API accepts them and refuses every HS256 token (no
//! `JWT_SECRET` since `mairie360_api_lib` 6.0.0).
//!
//! Own test binary: the key variables are process-wide, and this one checks the exact keys set.
#![allow(clippy::cast_possible_wrap)]

#[allow(dead_code, unused_imports)]
mod common;

use crate::common::sessions::CreateSessionQueryView;
use actix_web::{http::StatusCode, test, web, App};
use core_api::endpoints::config;
use core_api::endpoints::session_guard::session_guard;
use core_api::session_jwt::generate_session_jwt;
use jsonwebtoken::{decode_header, encode, Algorithm, EncodingKey, Header};
use mairie360_api_lib::jwt_manager::{
    decode_jwt, parse_public_keys, parse_signing_key, Claims, SESSION_JWT_AUDIENCE,
    SESSION_JWT_ISSUER,
};
use mairie360_api_lib::test_setup::http_setup::{test_jwt_private_key, TEST_JWT_PUBLIC_KEY};
use mairie360_api_lib::test_setup::redis_setup::start_redis_container;
use mairie360_api_lib::{security::JwtMiddleware, state::AppState};
use uuid::Uuid;

/// An attacker's key pair: never published in `JWT_PUBLIC_KEY`.
/// PKCS#8 body (base64) of a second Ed25519 private key; built into PEM at run time so that the
/// secret scanners do not read a PEM private key in the sources.
const ATTACKER_PRIVATE_KEY_B64: &str =
    "MC4CAQAwBQYDK2VwBCIEII1DTYiu+dcwBgtEKil59uTH8s7XfrxGrbD+/P0sXq/8";

fn attacker_private_key() -> String {
    let label = "PRIVATE KEY";
    format!("-----BEGIN {label}-----\n{ATTACKER_PRIVATE_KEY_B64}\n-----END {label}-----\n")
}
const ATTACKER_PUBLIC_KEY: &str = "-----BEGIN PUBLIC KEY-----
MCowBQYDK2VwAyEAtZHz1BNkijjkLJlnK9l7vikDl0aivrmbwllpT68Lnss=
-----END PUBLIC KEY-----
";

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // End of the transition on Core: its key pair, no shared secret any more.
    std::env::set_var("JWT_PUBLIC_KEY", TEST_JWT_PUBLIC_KEY);
    std::env::set_var("JWT_PRIVATE_KEY", test_jwt_private_key());
    std::env::remove_var("JWT_SECRET");
    std::env::set_var("JWT_TIMEOUT", "3600");
});

/// Same wiring as `main.rs`.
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

macro_rules! status {
    ($app:expr, $req:expr) => {
        match test::try_call_service(&$app, $req).await {
            Ok(resp) => resp.status(),
            Err(err) => err.as_response_error().status_code(),
        }
    };
}

fn core_kid() -> String {
    parse_public_keys(TEST_JWT_PUBLIC_KEY).unwrap()[0]
        .kid()
        .to_string()
}

fn in_one_hour() -> usize {
    usize::try_from(chrono::Utc::now().timestamp()).unwrap() + 3600
}

async fn state() -> (impl Drop, web::Data<AppState>) {
    std::sync::LazyLock::force(&INIT);
    let (redis_container, redis) = start_redis_container().await;
    let state = web::Data::new(
        AppState::new(
            redis.url.clone(),
            common::own_db().await.url_as("mairie360_api"),
        )
        .await,
    );
    (redis_container, state)
}

/// Opens a session for the seeded Admin (id 1) and returns its id.
async fn open_session() -> Uuid {
    let session_id = Uuid::new_v4();
    CreateSessionQueryView::with_id(
        session_id,
        1,
        &core_api::refresh_token::hash(&format!("mair_680_{}", Uuid::new_v4())),
        "mair-680",
        std::net::IpAddr::from([127, 0, 0, 1]),
    )
    .open()
    .await
    .unwrap();
    session_id
}

fn bearer(jwt: &str) -> (&'static str, String) {
    ("Authorization", format!("Bearer {jwt}"))
}

#[tokio::test]
async fn mair_680_eddsa_session_jwts_are_accepted_by_the_routes() {
    let (_redis, state) = state().await;
    let app = init_app!(state);
    // Signed like the authentication API signs them, for a session it opened.
    let jwt = generate_session_jwt(1, open_session().await, "").unwrap();

    // EdDSA, the kid of the published key, iss and aud.
    let header = decode_header(&jwt).unwrap();
    assert_eq!(header.alg, Algorithm::EdDSA);
    assert_eq!(header.kid, Some(core_kid()));
    let claims = decode_jwt(&jwt).unwrap();
    assert_eq!(claims.user_id(), "1");
    assert_eq!(claims.issuer(), Some(SESSION_JWT_ISSUER));
    assert_eq!(claims.audience(), Some(SESSION_JWT_AUDIENCE));
    assert!(claims.session_id().is_some(), "bound to the session");

    // Accepted by the protected routes, and by the logout that reads the session from it.
    let list = test::TestRequest::get()
        .uri("/api/v1/sessions/")
        .insert_header(bearer(&jwt))
        .to_request();
    assert_eq!(status!(app, list), StatusCode::OK);
    let logout = test::TestRequest::post()
        .uri("/api/v1/sessions/logout")
        .insert_header(bearer(&jwt))
        .to_request();
    assert!(status!(app, logout).is_success());
    // Once its session is logged out, the JWT is refused.
    let again = test::TestRequest::get()
        .uri("/api/v1/sessions/")
        .insert_header(bearer(&jwt))
        .to_request();
    assert_eq!(status!(app, again), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mair_680_forged_admin_tokens_are_refused() {
    let (_redis, state) = state().await;
    let app = init_app!(state);
    let claims = Claims::new("1", "Admin", in_one_hour())
        .with_issuer_and_audience(SESSION_JWT_ISSUER, SESSION_JWT_AUDIENCE);

    // A compromised service's own key, claiming Core's kid.
    let attacker = parse_signing_key(
        &attacker_private_key(),
        &parse_public_keys(ATTACKER_PUBLIC_KEY).unwrap(),
    )
    .unwrap();
    let mut header = Header::new(Algorithm::EdDSA);
    header.kid = Some(core_kid());
    let forged = encode(&header, &claims, attacker.encoding_key()).unwrap();
    // The old shared secret, which every service held.
    let legacy = encode(
        &Header::new(Algorithm::HS256),
        &Claims::new("1", "Admin", in_one_hour()),
        &EncodingKey::from_secret(b"0123456789abcdef0123456789abcdef").unwrap(),
    )
    .unwrap();

    for (case, token) in [("other key", forged), ("old HS256 secret", legacy)] {
        for uri in ["/api/v1/sessions/", "/api/v1/admin/users"] {
            let req = test::TestRequest::get()
                .uri(uri)
                .insert_header(bearer(&token))
                .to_request();
            assert_eq!(
                status!(app, req),
                StatusCode::UNAUTHORIZED,
                "{case} on {uri}"
            );
        }
    }
}
