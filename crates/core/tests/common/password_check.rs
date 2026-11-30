//! Password checks of the tests.
//!
//! Comparing a password with its hash is the authentication API's business: the role of this API
//! cannot read `users.password`. In the tests, the checker below stands for the authentication
//! API: it reads the hash with the superuser pool of the fixtures and compares it like the
//! authentication API does.

use super::{get_raw_pool, own_db_url};
use actix_web::web;
use core_api::auth_client::{PasswordCheck, PasswordCheckError, PasswordChecker};
use mairie360_api_lib::password::is_hashed;
use std::sync::Arc;

/// Answers from the stored hash of the account, read through a superuser pool.
struct StoredPasswordChecker {
    pool: sqlx::PgPool,
}

#[async_trait::async_trait]
impl PasswordChecker for StoredPasswordChecker {
    async fn is_password_of(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        let Ok(user_id) = i32::try_from(user_id) else {
            return Ok(false);
        };
        let stored: Option<Option<String>> = sqlx::query_scalar(
            "SELECT password FROM users WHERE id = $1 AND NOT COALESCE(is_archived, FALSE)",
        )
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| PasswordCheckError::Unavailable(error.to_string()))?;
        // Unknown or archived account, or an account without a password.
        let Some(Some(stored)) = stored else {
            return Ok(false);
        };
        // Accounts created before the password migration still hold a plaintext password.
        if !is_hashed(&stored) {
            return Ok(password == stored.trim());
        }
        Ok(core_api::passwords::verify(password, &stored)
            .await
            .unwrap_or(false))
    }
}

/// Never answers, like an authentication API that is down.
struct UnavailableChecker;

#[async_trait::async_trait]
impl PasswordChecker for UnavailableChecker {
    async fn is_password_of(
        &self,
        _user_id: u64,
        _password: &str,
    ) -> Result<bool, PasswordCheckError> {
        Err(PasswordCheckError::Unavailable(
            "connection refused".to_string(),
        ))
    }
}

/// The app data of the routes that require the current password, answering from the database of
/// the calling test.
pub async fn password_check() -> web::Data<PasswordCheck> {
    password_check_in(get_raw_pool(own_db_url().await).await)
}

/// Same as [`password_check`], answering from `pool` (a superuser pool of the fixtures).
pub fn password_check_in(pool: sqlx::PgPool) -> web::Data<PasswordCheck> {
    web::Data::new(PasswordCheck::new(Arc::new(StoredPasswordChecker { pool })))
}

/// A password check whose authentication API does not answer.
pub fn unavailable_password_check() -> web::Data<PasswordCheck> {
    web::Data::new(PasswordCheck::new(Arc::new(UnavailableChecker)))
}
