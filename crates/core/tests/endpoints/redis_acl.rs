//! MAIR-267: under the chart's Redis ACL (`core-api` may only use `~core-api:*`, `revoked:*` and
//! `session:*`), the revocation list is written without the `core-api:` prefix, with a TTL.

use crate::common::acl_redis::AclRedis;
use crate::common::core_db_url;
use actix_web::web;
use mairie360_api_lib::state::AppState;
use redis::Commands;
use serial_test::serial;

static INIT: std::sync::LazyLock<()> = std::sync::LazyLock::new(|| {
    // Same values as the other endpoint tests: they share the test binary.
    mairie360_api_lib::test_setup::http_setup::init_test_jwt_env();
    std::env::set_var("JWT_TIMEOUT", "3600");
});

/// Sets `REDIS_URL` like the chart does (credentials of the `core-api` user) for the duration of
/// a test, so Core's keys get the `core-api:` prefix; restored even if the test panics.
struct RedisUrlGuard;

impl RedisUrlGuard {
    fn set(url: &str) -> Self {
        std::env::remove_var("REDIS_KEY_PREFIX");
        std::env::remove_var("REDIS_USERNAME");
        std::env::set_var("REDIS_URL", url);
        Self
    }
}

impl Drop for RedisUrlGuard {
    fn drop(&mut self) {
        std::env::remove_var("REDIS_URL");
    }
}

/// TTL of `key` in `1..=max`.
fn assert_ttl(conn: &mut redis::Connection, key: &str, max: u64) {
    let ttl: i64 = conn.ttl(key).unwrap();
    assert!(
        ttl > 0 && ttl.unsigned_abs() <= max,
        "{key}: ttl = {ttl} (max {max})"
    );
}

#[tokio::test]
#[serial(process_env, fake_resend)]
async fn revocation_list_stays_unprefixed_under_the_acl() {
    std::sync::LazyLock::force(&INIT);
    let redis = AclRedis::start().await;
    let _env = RedisUrlGuard::set(&redis.url_as("core-api"));

    let state = web::Data::new(AppState::new(redis.url_as("core-api"), core_db_url().await).await);
    let sid = uuid::Uuid::new_v4();
    core_api::session_revocation::publish_revoked_session(state.get_redis(), sid, 60)
        .await
        .unwrap();

    let mut admin = redis.admin();
    assert_ttl(&mut admin, &format!("revoked:{sid}"), 60);
}
