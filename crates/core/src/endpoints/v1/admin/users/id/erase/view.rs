use crate::database::users::erasure::AnonymizeUserResult;
use serde::Serialize;
use utoipa::ToSchema;

/// What the erasure did (MAIR-289).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ErasureView {
    /// The erased account (the row stays, without identity, so that shared objects keep their
    /// references).
    #[schema(example = 42)]
    pub user_id: i32,
    /// `true` when the account had already been anonymized: nothing was changed.
    #[schema(example = false)]
    pub already_anonymized: bool,
    /// The administrator who took over the user's groups, projects and non-private events.
    #[schema(example = 2, nullable)]
    pub handed_over_to: Option<i32>,
    /// Private events of the user, deleted.
    #[schema(example = 3, nullable)]
    pub deleted_private_events: Option<i64>,
    /// Sessions of the user, closed and published to the revocation list.
    #[schema(example = 2)]
    pub revoked_sessions: usize,
    /// `false` when Redis did not accept every closed session on the revocation list: Core
    /// refuses their JWTs anyway, the other APIs only once they expire.
    #[schema(example = true)]
    pub revocation_published: bool,
    /// Steps of the erasure the compliance service has not finished yet (`resend`, `database`,
    /// `s3`, `redis`, `backup_key`): it retries them in the background. Empty once the account
    /// is erased everywhere.
    #[schema(example = json!([]))]
    pub pending_steps: Vec<String>,
}

impl ErasureView {
    /// The database step ran during this request.
    #[must_use]
    pub fn new(
        result: &AnonymizeUserResult,
        revocation_published: bool,
        pending_steps: Vec<String>,
    ) -> Self {
        Self {
            user_id: result.user_id,
            already_anonymized: result.already_anonymized,
            handed_over_to: result.handed_over_to,
            deleted_private_events: result.deleted_private_events,
            revoked_sessions: result.revoked_sessions.len(),
            revocation_published,
            pending_steps,
        }
    }

    /// The database step did not run during this request: done by an earlier one
    /// (`already_anonymized`), or still waiting for an earlier step the service retries.
    #[must_use]
    pub const fn without_anonymization(
        user_id: i32,
        already_anonymized: bool,
        pending_steps: Vec<String>,
    ) -> Self {
        Self {
            user_id,
            already_anonymized,
            handed_over_to: None,
            deleted_private_events: None,
            revoked_sessions: 0,
            revocation_published: true,
            pending_steps,
        }
    }
}
