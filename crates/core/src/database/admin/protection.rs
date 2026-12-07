//! What protects the account of an administrator from another administrator, and the audit context
//! of an administrator's write on the `users` table.

use crate::database::ids::id_to_sql;
use mairie360_api_lib::database::db_interface::{ApiRequestDto, QueryParam};
use std::fmt::Display;

/// `true` when user `user_id` holds the `Admin` role, whatever the state of the account (a
/// suspended or archived administrator stays one: `is_admin()` would let it through). Run inside
/// the transaction of the write it guards.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HoldsAdminRoleQueryView {
    params: Vec<QueryParam>,
}

impl HoldsAdminRoleQueryView {
    #[must_use]
    pub fn new(user_id: u64) -> Self {
        Self {
            params: vec![QueryParam::I32(id_to_sql(user_id))],
        }
    }
}

impl ApiRequestDto for HoldsAdminRoleQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT EXISTS ( \
            SELECT 1 FROM user_roles ur JOIN roles r ON r.id = ur.role_id \
            WHERE ur.user_id = $1 AND r.name = 'Admin' \
         )"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for HoldsAdminRoleQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HoldsAdminRoleQueryView: {:?}", self.params)
    }
}

/// Reason written in `users_audit_log.reason` when an administrator resets the password of an
/// account.
pub const ADMIN_PASSWORD_RESET_REASON: &str = "admin_password_reset";

/// Names, for the rest of the transaction only (`set_config(..., true)`), the administrator acting
/// and the reason of the change: the audit trigger of `users` writes them in `action_by` and
/// `reason`. Never set for the session: the connection goes back to the pool.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AuditContextQueryView {
    params: Vec<QueryParam>,
}

impl AuditContextQueryView {
    #[must_use]
    pub fn new(actor_id: u64, reason: &str) -> Self {
        Self {
            params: vec![
                QueryParam::Text(actor_id.to_string()),
                QueryParam::Text(reason.to_owned()),
            ],
        }
    }
}

impl ApiRequestDto for AuditContextQueryView {
    fn query_sql(&self) -> &'static str {
        "SELECT set_config('myapp.current_user_id', $1, true) || set_config('myapp.audit_reason', $2, true)"
    }

    fn query_params(&self) -> &[QueryParam] {
        &self.params
    }
}

impl Display for AuditContextQueryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AuditContextQueryView: {:?}", self.params)
    }
}
