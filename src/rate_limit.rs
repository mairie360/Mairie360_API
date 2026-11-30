//! Which routes the per-user rate limiter of the `/api` scope applies to.
//!
//! The limiter of the lib (`RATE_LIMIT_PER_SECOND` / `RATE_LIMIT_BURST`, one budget per user for
//! every route) guards the modules that have no limit of their own. The Core module limits its
//! routes one by one instead (`core_api::rate_limit`: sign-in per address and per account,
//! password and second-factor attempts per user, ...), with budgets fitted to each of them: the
//! general budget is not added on top.

use actix_web::body::BoxBody;
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::middleware::Next;
use actix_web::Error;
use mairie360_api_lib::security::rate_limit_middleware;

/// Prefix of the routes of the API.
const API_PREFIX: &str = "/api/v1/";

/// First path segments of the Core module, whose routes carry their own limits.
const CORE_SEGMENTS: [&str; 6] = ["auth", "groups", "ressources", "roles", "sessions", "user"];

/// `/admin` is Core's, except the administration of the ELearning module under it.
const ADMIN_SEGMENT: &str = "admin";
const ELEARNING_ADMIN_SEGMENT: &str = "elearning";

/// Whether `path` is a route of the Core module. Anything that does not match exactly (another
/// letter case, an empty segment, a dot segment) is not: when in doubt the general budget applies.
#[must_use]
pub fn has_route_limits(path: &str) -> bool {
    let Some(rest) = path.strip_prefix(API_PREFIX) else {
        return false;
    };
    let mut segments = rest.split('/');
    match segments.next() {
        Some(ADMIN_SEGMENT) => segments.next() != Some(ELEARNING_ADMIN_SEGMENT),
        Some(first) => CORE_SEGMENTS.contains(&first),
        None => false,
    }
}

/// The per-user limiter of the lib, skipped on the routes that have their own limits. Use with
/// `actix_web::middleware::from_fn`, wrapped **inside** `JwtMiddleware` like the lib's.
///
/// # Errors
///
/// The error of the wrapped service.
pub async fn module_rate_limit(
    req: ServiceRequest,
    next: Next<BoxBody>,
) -> Result<ServiceResponse<BoxBody>, Error> {
    if has_route_limits(req.path()) {
        next.call(req).await
    } else {
        rate_limit_middleware(req, next).await
    }
}

#[cfg(test)]
mod tests {
    use super::has_route_limits;

    #[test]
    fn core_routes_carry_their_own_limits() {
        for path in [
            "/api/v1/auth/login",
            "/api/v1/sessions/",
            "/api/v1/user/me/",
            "/api/v1/user/search",
            "/api/v1/groups/3/",
            "/api/v1/roles/",
            "/api/v1/ressources/add_access",
            "/api/v1/admin/users/",
            "/api/v1/admin/two-factor-policy/",
        ] {
            assert!(has_route_limits(path), "{path}");
        }
    }

    #[test]
    fn the_other_modules_keep_the_general_budget() {
        for path in [
            "/api/v1/projects/",
            "/api/v1/tasks/",
            "/api/v1/events/",
            "/api/v1/calendar",
            "/api/v1/chats/5/messages/",
            "/api/v1/formations/",
            "/api/v1/admin/elearning/users/",
            "/api/v1/search",
            "/health",
        ] {
            assert!(!has_route_limits(path), "{path}");
        }
    }

    /// A path that only looks like a Core route does not escape the general budget.
    #[test]
    fn near_misses_keep_the_general_budget() {
        for path in [
            "/api/v1/AUTH/login",
            "/api/v1//auth/login",
            "/api/v1/../auth/login",
            "/api/v1/authx/",
            "/api/v2/auth/login",
            "/api/v1/",
        ] {
            assert!(!has_route_limits(path), "{path}");
        }
    }
}
