//! The compliance service of the tests.
//!
//! The erasure of an account is run by the compliance service; in the tests, the eraser below
//! stands for it: it runs the database step (`anonymize_user()`) on the database of the test, the
//! only step of the erasure this API can observe, and answers like the service does.

use actix_web::web;
use core_api::compliance_client::{
    AccountEraser, ComplianceErasure, ErasureError, ErasureOutcome, ErasureStep,
};
use core_api::database::users::erasure::{AnonymizeUserResult, ERASURE_REFUSED, UNKNOWN_USER};
use std::sync::{Arc, Mutex};

fn steps(status: &str) -> Vec<ErasureStep> {
    ["resend", "database", "s3", "redis", "backup_key"]
        .into_iter()
        .map(|step| ErasureStep {
            step: step.to_string(),
            status: status.to_string(),
        })
        .collect()
}

/// Runs `anonymize_user()` through `pool` (a superuser pool of the fixtures) and records the
/// accounts it was asked to erase.
struct DatabaseEraser {
    pool: sqlx::PgPool,
    asked: Arc<Mutex<Vec<u64>>>,
}

#[async_trait::async_trait]
impl AccountEraser for DatabaseEraser {
    async fn erase(&self, user_id: u64) -> Result<ErasureOutcome, ErasureError> {
        self.asked.lock().unwrap().push(user_id);
        let id = i32::try_from(user_id).map_err(|_| ErasureError::UnknownUser)?;
        let answer: Result<serde_json::Value, sqlx::Error> =
            sqlx::query_scalar("SELECT anonymize_user($1)")
                .bind(id)
                .fetch_one(&self.pool)
                .await;
        match answer {
            Ok(value) => Ok(ErasureOutcome {
                steps: steps("done"),
                anonymization: Some(
                    serde_json::from_value::<AnonymizeUserResult>(value)
                        .map_err(|error| ErasureError::Unavailable(error.to_string()))?,
                ),
            }),
            Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some(UNKNOWN_USER) => {
                Err(ErasureError::UnknownUser)
            }
            Err(sqlx::Error::Database(error))
                if error.code().as_deref() == Some(ERASURE_REFUSED) =>
            {
                Err(ErasureError::Refused("seeded_admin".to_string()))
            }
            Err(error) => Err(ErasureError::Unavailable(error.to_string())),
        }
    }
}

/// Answers a fixed outcome, like a service whose earlier steps are failing or that is down.
struct FixedEraser {
    answer: Result<ErasureOutcome, ErasureError>,
    asked: Arc<Mutex<Vec<u64>>>,
}

#[async_trait::async_trait]
impl AccountEraser for FixedEraser {
    async fn erase(&self, user_id: u64) -> Result<ErasureOutcome, ErasureError> {
        self.asked.lock().unwrap().push(user_id);
        self.answer.clone()
    }
}

/// The ids the fake service was asked to erase.
pub type Asked = Arc<Mutex<Vec<u64>>>;

/// The eraser of the erasure route, running `anonymize_user()` on `pool`.
pub fn database_erasure(pool: sqlx::PgPool) -> (web::Data<ComplianceErasure>, Asked) {
    let asked = Asked::default();
    let eraser = DatabaseEraser {
        pool,
        asked: asked.clone(),
    };
    (
        web::Data::new(ComplianceErasure::new(Arc::new(eraser))),
        asked,
    )
}

/// An eraser that answers `answer` whatever the account.
pub fn fixed_erasure(
    answer: Result<ErasureOutcome, ErasureError>,
) -> (web::Data<ComplianceErasure>, Asked) {
    let asked = Asked::default();
    let eraser = FixedEraser {
        answer,
        asked: asked.clone(),
    };
    (
        web::Data::new(ComplianceErasure::new(Arc::new(eraser))),
        asked,
    )
}

/// The steps of an erasure whose Resend step failed: nothing anonymized yet.
pub fn resend_failing() -> ErasureOutcome {
    let mut steps = steps("pending");
    steps[0].status = "failed".to_string();
    ErasureOutcome {
        steps,
        anonymization: None,
    }
}
