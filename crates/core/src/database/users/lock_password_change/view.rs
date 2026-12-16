//! Lock of an account for the change of its password (MAIR-1475).
//!
//! The checks of `POST /api/v1/user/me/password` (the current password, the recent ones) are
//! answered by the authentication API, and the new hash is written afterwards. Without a lock,
//! two changes of one account both passed the checks before either wrote: the second one then
//! wrote over the first (its current password no longer was), or wrote again the password the
//! first had just set. Locking the account row first, in the transaction of the write, makes the
//! second change wait for the first to commit; its checks then see the new password.
//!
//! `FOR NO KEY UPDATE` is the lock the write of the hash takes anyway, so it adds no other
//! conflict, and the reads of the authentication API (plain `SELECT`s) are never blocked by it.

use crate::database::ids::id_to_sql;
use mairie360_api_lib::database::db_interface::{ApiRequestDto, QueryParam};
use std::fmt::Display;

/// Locks the row of a non-archived account until the end of the transaction.
///
/// Read with `fetch_all::<i32>`: the account id, or nothing for an unknown or archived account
/// (its checks then refuse it as before).
#[derive(Debug, serde::Deserialize)]
pub struct LockPasswordChangeQueryView {
    user_id: u64,
    params: Vec<QueryParam>,
}

impl LockPasswordChangeQueryView {
    #[must_use]
    pub fn new(user_id: u64) -> Self {
        Self {
            user_id,
            params: vec![QueryParam::I32(id_to_sql(user_id))],
        }
    }
}

impl ApiRequestDto for LockPasswordChangeQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT to_jsonb(id) FROM users \
         WHERE id = $1 AND COALESCE(is_archived, false) = false FOR NO KEY UPDATE"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for LockPasswordChangeQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LockPasswordChangeQueryView: user_id = {}", self.user_id)
    }
}
