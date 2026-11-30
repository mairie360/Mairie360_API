//! The session JWTs carry the caller's role in `role` (MAIR-529): the BFFs read it from the token
//! instead of calling `BFF_user /me`. There is no `roles` claim.

use core_api::session_jwt::decode_session_jwt;
use serde_json::json;

/// Sets the JWT environment once: every module of this binary uses the same secret (MAIR-1002), and
/// the tests run in parallel, so writing it in each test would race with the readers.
fn init_env() {
    static JWT_ENV: std::sync::Once = std::sync::Once::new();
    JWT_ENV.call_once(|| {
        mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
        std::env::set_var("JWT_TIMEOUT", "3600");
    });
}

#[tokio::test]
async fn mair_529_jwt_issued_before_the_role_claim_still_decodes() {
    init_env();
    // A JWT signed by the lib (empty `role`, no `sid`), like those issued before MAIR-529.
    let jwt = mairie360_api_lib::jwt_manager::generate_jwt("1", "").unwrap();

    let claims = decode_session_jwt(&jwt).unwrap();

    assert_eq!(claims.role(), "");
    assert_eq!(claims.user_id(), Some(1));
}

#[tokio::test]
async fn mair_529_jwt_still_carrying_a_roles_claim_still_decodes() {
    init_env();
    // Signed by Core#293, which added a `roles` array next to `role`: valid until it expires.
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let jwt = crate::common::session_tokens::sign_like_core(
        &json!({ "sub": "1", "role": "Admin", "exp": exp, "sid": uuid::Uuid::new_v4(), "roles": ["Admin", "Agent"] }),
    );

    let claims = decode_session_jwt(&jwt).unwrap();

    assert_eq!(claims.role(), "Admin");
    assert_eq!(claims.user_id(), Some(1));
}
