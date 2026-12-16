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

    /// The current password, or a hash of `password_history` (MAIR-1418) when the database of
    /// the tests already has the table.
    async fn is_password_reused(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        if self.is_password_of(user_id, password).await? {
            return Ok(true);
        }
        let Ok(user_id) = i32::try_from(user_id) else {
            return Err(PasswordCheckError::Unavailable(
                "unknown account".to_string(),
            ));
        };
        let history: Vec<String> =
            sqlx::query_scalar("SELECT password FROM password_history WHERE user_id = $1")
                .bind(user_id)
                .fetch_all(&self.pool)
                .await
                // An older database without the table: nothing in the history.
                .unwrap_or_default();
        for stored in history {
            if core_api::passwords::verify(password, &stored)
                .await
                .unwrap_or(false)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Checks like the stored checker, but each call of the reuse check first waits up to two
/// seconds for `parties` calls to reach it (MAIR-1475): concurrent password changes then all
/// pass their checks before any of them writes, unless the change serializes them.
struct RendezvousChecker {
    inner: StoredPasswordChecker,
    barrier: Arc<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl PasswordChecker for RendezvousChecker {
    async fn is_password_of(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        self.inner.is_password_of(user_id, password).await
    }

    async fn is_password_reused(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.barrier.wait()).await;
        self.inner.is_password_reused(user_id, password).await
    }
}

/// Checks the current password like the stored checker, but says every new password was used.
struct AlwaysReusedChecker(StoredPasswordChecker);

#[async_trait::async_trait]
impl PasswordChecker for AlwaysReusedChecker {
    async fn is_password_of(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        self.0.is_password_of(user_id, password).await
    }

    async fn is_password_reused(
        &self,
        _user_id: u64,
        _password: &str,
    ) -> Result<bool, PasswordCheckError> {
        Ok(true)
    }
}

/// Checks the current password like the stored checker, but cannot tell whether a password was
/// used: an authentication API without the history route, or one that fails on it.
struct ReuseUnavailableChecker(StoredPasswordChecker);

#[async_trait::async_trait]
impl PasswordChecker for ReuseUnavailableChecker {
    async fn is_password_of(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        self.0.is_password_of(user_id, password).await
    }

    async fn is_password_reused(
        &self,
        _user_id: u64,
        _password: &str,
    ) -> Result<bool, PasswordCheckError> {
        Err(PasswordCheckError::Unavailable(
            "status 404 Not Found".to_string(),
        ))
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

    async fn is_password_reused(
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

/// A password check that says every new password was used recently (MAIR-1418).
pub async fn always_reused_password_check() -> web::Data<PasswordCheck> {
    let pool = get_raw_pool(own_db_url().await).await;
    web::Data::new(PasswordCheck::new(Arc::new(AlwaysReusedChecker(
        StoredPasswordChecker { pool },
    ))))
}

/// A password check that verifies the current password but cannot answer about the history.
pub async fn reuse_unavailable_password_check() -> web::Data<PasswordCheck> {
    let pool = get_raw_pool(own_db_url().await).await;
    web::Data::new(PasswordCheck::new(Arc::new(ReuseUnavailableChecker(
        StoredPasswordChecker { pool },
    ))))
}

/// A password check whose reuse check waits for `parties` concurrent calls (MAIR-1475).
pub async fn rendezvous_password_check(parties: usize) -> web::Data<PasswordCheck> {
    let pool = get_raw_pool(own_db_url().await).await;
    web::Data::new(PasswordCheck::new(Arc::new(RendezvousChecker {
        inner: StoredPasswordChecker { pool },
        barrier: Arc::new(tokio::sync::Barrier::new(parties)),
    })))
}
