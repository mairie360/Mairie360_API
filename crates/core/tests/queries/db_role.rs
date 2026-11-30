//! The code under test connects as `mairie360_api`, never as the superuser (MAIR-556): a superuser
//! ignores the grants of Database's `api_grants.sql`, so a query the API may not run in staging
//! would pass here.

use crate::common::{core_db_url, get_raw_pool};
use sqlx::error::DatabaseError;

#[tokio::test]
async fn the_code_under_test_runs_as_mairie360_api() {
    let pool = get_raw_pool(core_db_url().await).await;
    let (user, is_superuser): (String, bool) = sqlx::query_as(
        "SELECT current_user::TEXT, rolsuper FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(user, "mairie360_api");
    assert!(!is_superuser);
}

#[tokio::test]
async fn mairie360_api_is_held_to_its_grants() {
    // The access log is written by `check_access()` alone: the grants refuse it, as in staging.
    let pool = get_raw_pool(core_db_url().await).await;
    let error = sqlx::query("SELECT user_id FROM access_logs LIMIT 1")
        .fetch_optional(&pool)
        .await
        .expect_err("mairie360_api must not read the access log");

    let code = error.as_database_error().and_then(DatabaseError::code);

    assert_eq!(code.as_deref(), Some("42501"));
}

/// SQLSTATE of `statement` run as `mairie360_api`, `None` when the role may run it.
async fn sqlstate_as_the_role(statement: &'static str) -> Option<String> {
    let pool = get_raw_pool(core_db_url().await).await;
    match sqlx::query(statement).fetch_all(&pool).await {
        Ok(_) => None,
        Err(error) => Some(
            error
                .as_database_error()
                .and_then(DatabaseError::code)
                .unwrap_or_else(|| panic!("{statement}: {error}"))
                .into_owned(),
        ),
    }
}

/// Authentication belongs to the authentication API: this role can neither read a password hash,
/// nor open, rotate or delete a session, nor report a refresh token, nor delete an account
/// through the view of the active users.
#[tokio::test]
async fn mair_1239_mairie360_api_is_refused_what_belongs_to_the_authentication_api() {
    for statement in [
        "SELECT password FROM users LIMIT 1",
        "SELECT * FROM users LIMIT 1",
        "INSERT INTO sessions (user_id, token_hash, device_info, ip_address) \
         VALUES (1, 'refused', 'refused', '127.0.0.1')",
        "DELETE FROM sessions",
        "UPDATE sessions SET token_hash = 'refused'",
        "SELECT report_refresh_token_reuse('refused', 10, '127.0.0.1'::inet, 'refused')",
        "DELETE FROM v_users_active",
        "UPDATE session_security_alerts SET sent_at = now()",
    ] {
        assert_eq!(
            sqlstate_as_the_role(statement).await.as_deref(),
            Some("42501"),
            "{statement}"
        );
    }
}

/// What the role keeps for its own routes: whether an account has a password (never the hash),
/// closing a session, acknowledging an alert.
#[tokio::test]
async fn mair_1239_mairie360_api_keeps_what_its_routes_use() {
    for statement in [
        "SELECT has_password FROM v_users_password_state LIMIT 1",
        "UPDATE sessions SET revoked_at = now() WHERE false",
        "UPDATE session_security_alerts SET acknowledged_at = now() WHERE false",
    ] {
        assert_eq!(sqlstate_as_the_role(statement).await, None, "{statement}");
    }
}
