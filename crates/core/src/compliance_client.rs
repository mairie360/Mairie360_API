//! What the business API asks the compliance service of the instance.
//!
//! The erasure of an account is run by the compliance service: it is the only service holding the
//! rights on Resend, S3, Redis and the backup keys, and it runs the database step
//! (`anonymize_user()`) between them, in order, retrying what fails. This API checks the request
//! first (administrator, `fn_erasure_refusal`), then asks the service and publishes to the
//! revocation list the sessions the database step closed. The route is guarded by the service
//! secret of the compliance service and never reached from outside the cluster.

use crate::database::users::erasure::AnonymizeUserResult;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;

/// Header carrying the service secret.
const INTERNAL_TOKEN_HEADER: &str = "X-Internal-Token";
/// The erasure runs several remote steps (Resend, S3, Redis, key manager), each bounded by the
/// service: beyond this, the service is considered down.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Why the compliance service did not erase the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErasureError {
    /// No such account.
    UnknownUser,
    /// `anonymize_user()` would refuse it (`seeded_admin`, `no_admin`): nothing was erased.
    Refused(String),
    /// The service did not answer, or answered something else than a result.
    Unavailable(String),
}

impl std::fmt::Display for ErasureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownUser => write!(f, "unknown account"),
            Self::Refused(reason) => write!(f, "erasure refused: {reason}"),
            Self::Unavailable(reason) => {
                write!(
                    f,
                    "the compliance service could not erase the account: {reason}"
                )
            }
        }
    }
}

/// A step of the erasure and its status, as the compliance service records it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ErasureStep {
    /// `resend`, `database`, `s3`, `redis`, `backup_key`.
    pub step: String,
    /// `pending`, `done`, `failed` or `refused`.
    pub status: String,
}

/// What the compliance service answered.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ErasureOutcome {
    pub steps: Vec<ErasureStep>,
    /// The answer of `anonymize_user()` when the database step ran during this request.
    #[serde(default)]
    pub anonymization: Option<AnonymizeUserResult>,
}

impl ErasureOutcome {
    /// The steps the service has not finished yet: it retries them in the background.
    #[must_use]
    pub fn pending_steps(&self) -> Vec<String> {
        self.steps
            .iter()
            .filter(|s| s.status != "done")
            .map(|s| s.step.clone())
            .collect()
    }

    /// Whether the database step (the anonymization) is done.
    #[must_use]
    pub fn anonymized(&self) -> bool {
        self.steps
            .iter()
            .any(|s| s.step == "database" && s.status == "done")
    }
}

/// Erases an account everywhere.
#[async_trait::async_trait]
pub trait AccountEraser: Send + Sync {
    async fn erase(&self, user_id: u64) -> Result<ErasureOutcome, ErasureError>;
}

/// The eraser the handlers extract (`web::Data<ComplianceErasure>`).
#[derive(Clone)]
pub struct ComplianceErasure(Arc<dyn AccountEraser>);

impl ComplianceErasure {
    #[must_use]
    pub fn new(eraser: Arc<dyn AccountEraser>) -> Self {
        Self(eraser)
    }

    /// Reads `COMPLIANCE_API_URL` (base URL of the compliance service inside the cluster) and
    /// `COMPLIANCE_API_TOKEN` (its service secret).
    ///
    /// # Errors
    ///
    /// When one of them is missing or empty: the API must not start without a way to erase an
    /// account, it would refuse every erasure.
    pub fn from_env() -> Result<Self, String> {
        Self::for_compliance_api(
            &required_env("COMPLIANCE_API_URL")?,
            required_env("COMPLIANCE_API_TOKEN")?,
        )
    }

    /// The eraser that asks the compliance service at `base_url`, presenting `token`.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn for_compliance_api(base_url: &str, token: String) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|error| format!("HTTP client: {error}"))?;
        Ok(Self::new(Arc::new(ComplianceApi {
            erasures_url: format!("{}/api/v1/erasures", base_url.trim_end_matches('/')),
            token,
            client,
        })))
    }

    /// See [`AccountEraser::erase`].
    ///
    /// # Errors
    ///
    /// When the account is unknown, the erasure refused, or the service could not answer.
    pub async fn erase(&self, user_id: u64) -> Result<ErasureOutcome, ErasureError> {
        self.0.erase(user_id).await
    }
}

fn required_env(name: &str) -> Result<String, String> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(format!("{name} must be set")),
    }
}

/// The erasure route of the compliance service.
struct ComplianceApi {
    erasures_url: String,
    token: String,
    client: reqwest::Client,
}

#[derive(Deserialize)]
struct Refused {
    reason: String,
}

#[async_trait::async_trait]
impl AccountEraser for ComplianceApi {
    async fn erase(&self, user_id: u64) -> Result<ErasureOutcome, ErasureError> {
        let unavailable =
            |error: reqwest::Error| ErasureError::Unavailable(error.without_url().to_string());
        let response = self
            .client
            .post(format!("{}/{user_id}", self.erasures_url))
            .header(INTERNAL_TOKEN_HEADER, &self.token)
            .send()
            .await
            .map_err(unavailable)?;
        match response.status() {
            reqwest::StatusCode::ACCEPTED | reqwest::StatusCode::OK => {
                response.json::<ErasureOutcome>().await.map_err(unavailable)
            }
            reqwest::StatusCode::NOT_FOUND => Err(ErasureError::UnknownUser),
            reqwest::StatusCode::CONFLICT => {
                let reason = response
                    .json::<Refused>()
                    .await
                    .map_or_else(|_| "refused".to_string(), |r| r.reason);
                Err(ErasureError::Refused(reason))
            }
            status => Err(ErasureError::Unavailable(format!("status {status}"))),
        }
    }
}
