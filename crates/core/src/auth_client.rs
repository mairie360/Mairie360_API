//! What the business API asks the authentication API.
//!
//! This API manages accounts but can never read a password hash: its Postgres role has no grant
//! on `users.password`. Before a change that requires the current password (e-mail, password,
//! second factor) it asks the authentication API, over its internal routes, whether the password
//! is the one of the account, and before a password change whether the new password was used
//! recently (MAIR-1418). Those routes are guarded by a service secret and are never reached
//! from outside the cluster.

use std::sync::Arc;
use std::time::Duration;

/// Header carrying the service secret of the internal routes.
const INTERNAL_TOKEN_HEADER: &str = "X-Internal-Token";
/// A password check is one argon2 verification: a slow answer means the service is down.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a password could not be checked. Never says whether the password was right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasswordCheckError {
    /// The authentication API did not answer, or answered something else than a result.
    Unavailable(String),
}

impl std::fmt::Display for PasswordCheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) => {
                write!(
                    f,
                    "the authentication API could not check the password: {reason}"
                )
            }
        }
    }
}

/// Tells whether a password is the one of an account.
#[async_trait::async_trait]
pub trait PasswordChecker: Send + Sync {
    /// `Ok(false)` for a wrong password, an account without a password, an unknown or archived
    /// account: the caller answers the same way to all of them.
    async fn is_password_of(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError>;

    /// Whether `password` is the current password of the account or one of its recent ones (the
    /// history the database keeps, MAIR-1418). `Ok(true)` refuses the change. An unknown or
    /// archived account is an error: the caller checked the current password just before.
    async fn is_password_reused(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError>;
}

/// The checker the handlers extract (`web::Data<PasswordCheck>`).
#[derive(Clone)]
pub struct PasswordCheck(Arc<dyn PasswordChecker>);

impl PasswordCheck {
    #[must_use]
    pub fn new(checker: Arc<dyn PasswordChecker>) -> Self {
        Self(checker)
    }

    /// Reads `AUTH_API_URL` (base URL of the authentication API inside the cluster) and
    /// `INTERNAL_API_TOKEN` (the service secret both APIs share).
    ///
    /// # Errors
    ///
    /// When one of them is missing or empty: the API must not start without a way to check a
    /// password, it would refuse every change that requires one.
    pub fn from_env() -> Result<Self, String> {
        Self::for_auth_api(
            &required_env("AUTH_API_URL")?,
            required_env("INTERNAL_API_TOKEN")?,
        )
    }

    /// The checker that asks the authentication API at `base_url`, presenting `token`.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn for_auth_api(base_url: &str, token: String) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| format!("HTTP client: {error}"))?;
        Ok(Self::new(Arc::new(AuthApi {
            verify_url: format!(
                "{}/internal/v1/passwords/verify",
                base_url.trim_end_matches('/')
            ),
            reused_url: format!(
                "{}/internal/v1/passwords/reused",
                base_url.trim_end_matches('/')
            ),
            token,
            client,
        })))
    }

    /// See [`PasswordChecker::is_password_of`].
    ///
    /// # Errors
    ///
    /// When the authentication API could not answer.
    pub async fn is_password_of(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        self.0.is_password_of(user_id, password).await
    }

    /// See [`PasswordChecker::is_password_reused`].
    ///
    /// # Errors
    ///
    /// When the authentication API could not answer: never read as "not reused".
    pub async fn is_password_reused(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        self.0.is_password_reused(user_id, password).await
    }
}

fn required_env(name: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(format!("{name} must be set")),
    }
}

/// The internal routes of the authentication API.
struct AuthApi {
    verify_url: String,
    reused_url: String,
    token: String,
    client: reqwest::Client,
}

#[derive(serde::Serialize)]
struct VerifyRequest<'a> {
    user_id: u64,
    password: &'a str,
}

#[derive(serde::Deserialize)]
struct VerifyResponse {
    valid: bool,
}

#[derive(serde::Deserialize)]
struct ReusedResponse {
    reused: bool,
}

impl AuthApi {
    /// Posts `{user_id, password}` to `url` with the service secret.
    async fn post(
        &self,
        url: &str,
        user_id: u64,
        password: &str,
    ) -> Result<reqwest::Response, PasswordCheckError> {
        self.client
            .post(url)
            .header(INTERNAL_TOKEN_HEADER, &self.token)
            .json(&VerifyRequest { user_id, password })
            .send()
            .await
            // The error of the client may quote the URL, never the body: the password stays out.
            .map_err(|error| PasswordCheckError::Unavailable(error.without_url().to_string()))
    }
}

#[async_trait::async_trait]
impl PasswordChecker for AuthApi {
    async fn is_password_of(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        let response = self.post(&self.verify_url, user_id, password).await?;
        match response.status() {
            status if status.is_success() => response
                .json::<VerifyResponse>()
                .await
                .map(|body| body.valid)
                .map_err(|error| PasswordCheckError::Unavailable(error.without_url().to_string())),
            // Unknown or archived account, or a password the route refuses as malformed: not
            // the password of the account.
            reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::BAD_REQUEST => Ok(false),
            status => Err(PasswordCheckError::Unavailable(format!("status {status}"))),
        }
    }

    async fn is_password_reused(
        &self,
        user_id: u64,
        password: &str,
    ) -> Result<bool, PasswordCheckError> {
        let response = self.post(&self.reused_url, user_id, password).await?;
        // Only a result says whether the password was used: a refused secret, an unknown account,
        // a failing service or an older authentication API without the route (404) are errors,
        // never a "not reused" that would let a recent password through.
        match response.status() {
            status if status.is_success() => response
                .json::<ReusedResponse>()
                .await
                .map(|body| body.reused)
                .map_err(|error| PasswordCheckError::Unavailable(error.without_url().to_string())),
            status => Err(PasswordCheckError::Unavailable(format!("status {status}"))),
        }
    }
}
