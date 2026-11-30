//! Rate limiting of the `/api` scope, route by route.
//!
//! There is no budget shared by every route: a caller (the authenticated user, or the address of
//! an anonymous caller on the public routes) has one budget **per route**, so a burst on one route
//! does not lock the others, and each route can be given the budget it needs.
//!
//! - A route is a method and a path whose ids are replaced by `{}`:
//!   `GET /api/v1/projects/{}/tasks/{}/` (see [`route_of`]).
//! - Every route gets the default budget (`RATE_LIMIT_PER_SECOND`, default 20, with bursts of
//!   `RATE_LIMIT_BURST`, default 50), unless [`ROUTE_BUDGETS`] gives it one of its own.
//! - `RATE_LIMIT_PER_SECOND=0` disables the limiter (load, scan and replay stacks).
//!
//! The counters live in memory, per instance of the API. The sign-in, password and second-factor
//! routes of the Core module keep, on top, the limits it applies itself per address, per account
//! and per user (`core_api::rate_limit`).

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroU32;
use std::sync::Arc;

use actix_web::body::BoxBody;
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::http::header::{ContentType, RETRY_AFTER};
use actix_web::middleware::Next;
use actix_web::{Error, HttpMessage, HttpResponse};
use governor::clock::{Clock, DefaultClock};
use governor::{DefaultKeyedRateLimiter, Quota};
use mairie360_api_lib::env_manager::get_env_var;
use mairie360_api_lib::security::{AuthenticatedUser, RateLimitConfig};
use percent_encoding::percent_decode_str;

/// A budget of its own for one route, instead of the default one.
#[derive(Debug, Clone, Copy)]
pub struct RouteBudget {
    /// The route, as [`route_of`] writes it: `GET /api/v1/projects/{}/`.
    pub route: &'static str,
    /// Requests per second, sustained.
    pub per_second: u32,
    /// Requests allowed at once.
    pub burst: u32,
}

/// The routes whose needs differ from the default budget. Add a line here, with the reason, when
/// a route must be tighter (costly, sensitive) or looser (polled by every client) than the others.
/// Estimates of use agreed on 2026-11-30, not measurements: adjust a line when the real traffic
/// says otherwise. The sign-in, password and second-factor routes are not here on purpose: Core
/// limits them itself per address and per account, finer than a budget per route.
pub const ROUTE_BUDGETS: &[RouteBudget] = &[
    // Costly or sensitive: rare in real use, heavy or irreversible when they run.
    // Full GDPR export of an account.
    RouteBudget {
        route: "GET /api/v1/user/me/export",
        per_second: 1,
        burst: 2,
    },
    // Full GDPR export of an account.
    RouteBudget {
        route: "GET /api/v1/admin/users/{}/export",
        per_second: 1,
        burst: 2,
    },
    // Irreversible erasure.
    RouteBudget {
        route: "POST /api/v1/admin/users/{}/erase",
        per_second: 1,
        burst: 2,
    },
    // Mass deletion.
    RouteBudget {
        route: "POST /api/v1/projects/bulk-delete/",
        per_second: 1,
        burst: 3,
    },
    // E-mails agents.
    RouteBudget {
        route: "POST /api/v1/admin/elearning/formations/{}/reminders/",
        per_second: 1,
        burst: 2,
    },
    // Builds a PDF.
    RouteBudget {
        route: "GET /api/v1/formations/{}/certificate/",
        per_second: 2,
        burst: 5,
    },
    // Builds the PDFs of a year.
    RouteBudget {
        route: "GET /api/v1/formations/certificates/",
        per_second: 2,
        burst: 5,
    },
    // Aggregates every enrolment.
    RouteBudget {
        route: "GET /api/v1/admin/elearning/stats/",
        per_second: 2,
        burst: 5,
    },
    // File upload.
    RouteBudget {
        route: "PUT /api/v1/user/me/photo",
        per_second: 1,
        burst: 3,
    },
    // An administrator resets an account.
    RouteBudget {
        route: "PATCH /api/v1/admin/users/{}/password",
        per_second: 2,
        burst: 5,
    },
    // An administrator resets an account.
    RouteBudget {
        route: "DELETE /api/v1/admin/users/{}/2fa",
        per_second: 2,
        burst: 5,
    },
    // One-off security action.
    RouteBudget {
        route: "POST /api/v1/sessions/revoke-others",
        per_second: 1,
        burst: 3,
    },
    // Searches: typed live, a `LIKE` in the database each time.
    // Five searches per call.
    RouteBudget {
        route: "GET /api/v1/search",
        per_second: 5,
        burst: 10,
    },
    // Search as you type.
    RouteBudget {
        route: "GET /api/v1/user/search",
        per_second: 10,
        burst: 20,
    },
    // Search as you type.
    RouteBudget {
        route: "GET /api/v1/projects/search",
        per_second: 10,
        burst: 20,
    },
    // Search as you type.
    RouteBudget {
        route: "GET /api/v1/calendar/search",
        per_second: 10,
        burst: 20,
    },
    // Search as you type.
    RouteBudget {
        route: "GET /api/v1/chats/search",
        per_second: 10,
        burst: 20,
    },
    // Search as you type.
    RouteBudget {
        route: "GET /api/v1/formations/search",
        per_second: 10,
        burst: 20,
    },
    // Search as you type.
    RouteBudget {
        route: "GET /api/v1/chats/{}/search/",
        per_second: 10,
        burst: 20,
    },
    // Directory search.
    RouteBudget {
        route: "GET /api/v1/user/",
        per_second: 10,
        burst: 20,
    },
    // Polled by the fronts all along: looser than the default.
    // Counter of the header.
    RouteBudget {
        route: "GET /api/v1/chats/unread/",
        per_second: 30,
        burst: 60,
    },
    // Chat list, polled since a cursor.
    RouteBudget {
        route: "GET /api/v1/chats/",
        per_second: 30,
        burst: 60,
    },
    // Messages of a chat, polled since a cursor.
    RouteBudget {
        route: "GET /api/v1/chats/{}/",
        per_second: 30,
        burst: 60,
    },
    // Acknowledged at each opening.
    RouteBudget {
        route: "POST /api/v1/chats/{}/read/",
        per_second: 30,
        burst: 60,
    },
];

/// Above this many tracked budgets, the ones back to full are forgotten.
const MAX_TRACKED_KEYS: usize = 50_000;

/// Who a budget belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Caller {
    /// Authenticated user (the middleware runs after `JwtMiddleware`).
    User(u64),
    /// Anonymous caller (public routes), by address.
    Address(IpAddr),
    /// No address known (test requests).
    Unknown,
}

/// The route of a request: its method and its path, each id replaced by `{}` (a segment made of
/// digits, or a UUID). Two requests on the same resource type share a route, whatever the row.
///
/// Each segment is percent-decoded first, like the router does before matching: `%33` is the id
/// `3` and `%70rojects` is `projects`, so an encoded spelling of a path gets the budget of the
/// route it reaches, not a fresh one.
#[must_use]
pub fn route_of(method: &str, path: &str) -> String {
    let mut route = String::with_capacity(method.len() + 1 + path.len());
    route.push_str(method);
    route.push(' ');
    for (index, segment) in path.split('/').enumerate() {
        if index > 0 {
            route.push('/');
        }
        let segment = percent_decode_str(segment).decode_utf8_lossy();
        route.push_str(if is_id(&segment) { "{}" } else { &segment });
    }
    route
}

fn is_id(segment: &str) -> bool {
    let digits = !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit());
    let uuid = segment.len() == 36
        && segment.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        });
    digits || uuid
}

struct Budgets {
    /// Every route without a budget of its own, keyed by caller and route.
    default: DefaultKeyedRateLimiter<(Caller, String)>,
    /// The routes of [`ROUTE_BUDGETS`], each with its limiter keyed by caller.
    own: HashMap<&'static str, DefaultKeyedRateLimiter<Caller>>,
}

/// The per-route limiter, shared by every worker: build it **once** in `main`, outside the
/// `HttpServer::new` closure, register a clone as app data and wrap the `/api` scope with
/// [`route_rate_limit`] inside `JwtMiddleware` (so that each user gets their own budgets).
#[derive(Clone)]
pub struct RouteLimiter {
    /// `None` when the limiter is disabled.
    budgets: Option<Arc<Budgets>>,
    trust_forwarded: bool,
}

fn quota(per_second: NonZeroU32, burst: NonZeroU32) -> Quota {
    Quota::per_second(per_second).allow_burst(burst)
}

impl RouteLimiter {
    /// The default budget of `config` on every route, and `budgets` on theirs.
    ///
    /// # Panics
    ///
    /// When a budget of `budgets` is zero: a route cannot be closed through its budget.
    #[must_use]
    pub fn new(config: RateLimitConfig, budgets: &[RouteBudget]) -> Self {
        let own = budgets
            .iter()
            .map(|budget| {
                let per_second = NonZeroU32::new(budget.per_second)
                    .unwrap_or_else(|| panic!("{}: a budget cannot be zero", budget.route));
                let burst = NonZeroU32::new(budget.burst)
                    .unwrap_or_else(|| panic!("{}: a burst cannot be zero", budget.route));
                (
                    budget.route,
                    DefaultKeyedRateLimiter::keyed(quota(per_second, burst)),
                )
            })
            .collect();
        Self {
            budgets: Some(Arc::new(Budgets {
                default: DefaultKeyedRateLimiter::keyed(quota(config.per_second, config.burst)),
                own,
            })),
            trust_forwarded: config.trust_forwarded,
        }
    }

    /// A limiter that lets every request through (load and scan stacks).
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            budgets: None,
            trust_forwarded: false,
        }
    }

    /// [`Self::new`] with the environment (`RATE_LIMIT_PER_SECOND`, `RATE_LIMIT_BURST`,
    /// `RATE_LIMIT_TRUST_FORWARDED`) and [`ROUTE_BUDGETS`], or [`Self::disabled`] when
    /// `RATE_LIMIT_PER_SECOND` is `0`.
    #[must_use]
    pub fn from_env() -> Self {
        let disabled = get_env_var("RATE_LIMIT_PER_SECOND")
            .is_some_and(|value| value.trim().parse::<u32>() == Ok(0));
        if disabled {
            tracing::warn!("rate limiting disabled by RATE_LIMIT_PER_SECOND=0");
            return Self::disabled();
        }
        Self::new(RateLimitConfig::from_env(), ROUTE_BUDGETS)
    }

    fn caller_of(&self, req: &ServiceRequest) -> Caller {
        if let Some(user) = req.extensions().get::<AuthenticatedUser>() {
            return Caller::User(user.id);
        }
        let forwarded = self
            .trust_forwarded
            .then(|| last_forwarded_hop(req))
            .flatten();
        forwarded
            .or_else(|| req.peer_addr().map(|addr| addr.ip()))
            .map_or(Caller::Unknown, Caller::Address)
    }

    /// `Ok` when the request fits the budget of `caller` on `route`, else the seconds to wait (at
    /// least 1).
    fn check(&self, caller: Caller, route: String) -> Result<(), u64> {
        let Some(budgets) = &self.budgets else {
            return Ok(());
        };
        let wait = |not_until: governor::NotUntil<_>| {
            not_until
                .wait_time_from(DefaultClock::default().now())
                .as_secs()
                .max(1)
        };
        if let Some(limiter) = budgets.own.get(route.as_str()) {
            if limiter.len() > MAX_TRACKED_KEYS {
                limiter.retain_recent();
            }
            return limiter.check_key(&caller).map_err(wait);
        }
        if budgets.default.len() > MAX_TRACKED_KEYS {
            budgets.default.retain_recent();
        }
        budgets.default.check_key(&(caller, route)).map_err(wait)
    }
}

/// The last hop of `X-Forwarded-For`: the address the trusted proxy saw, appended after whatever
/// the client sent. The hops on its left are client-controlled and ignored.
fn last_forwarded_hop(req: &ServiceRequest) -> Option<IpAddr> {
    req.headers()
        .get_all("x-forwarded-for")
        .next_back()
        .and_then(|value| value.as_bytes().rsplit(|byte| *byte == b',').next())
        .and_then(|hop| std::str::from_utf8(hop).ok())
        .map(str::trim)
        .and_then(|hop| {
            hop.parse::<IpAddr>()
                .ok()
                .or_else(|| hop.parse::<SocketAddr>().ok().map(|addr| addr.ip()))
        })
}

/// Answers `429 Too Many Requests` (with `Retry-After` and `X-RateLimit-After`) when the caller
/// exceeded their budget on the route. Use with `actix_web::middleware::from_fn`, wrapped
/// **inside** `JwtMiddleware`.
///
/// Without a [`RouteLimiter`] in app data, requests pass (and an error is logged), so a wiring
/// mistake never locks the API.
///
/// # Errors
///
/// The error of the wrapped service.
pub async fn route_rate_limit(
    req: ServiceRequest,
    next: Next<BoxBody>,
) -> Result<ServiceResponse<BoxBody>, Error> {
    let Some(limiter) = req.app_data::<RouteLimiter>().cloned() else {
        tracing::error!("route_rate_limit without a RouteLimiter in app data: not limited");
        return next.call(req).await;
    };
    let caller = limiter.caller_of(&req);
    let route = route_of(req.method().as_str(), req.path());
    match limiter.check(caller.clone(), route.clone()) {
        Ok(()) => next.call(req).await,
        Err(retry_after) => {
            // The caller is an internal id or an address, the route holds no id: neither is
            // personal data beyond what the request log already has.
            tracing::warn!(caller = ?caller, route, retry_after, "rate limit exceeded");
            let response = HttpResponse::TooManyRequests()
                .content_type(ContentType::plaintext())
                .insert_header((RETRY_AFTER, retry_after.to_string()))
                .insert_header(("X-RateLimit-After", retry_after.to_string()))
                .body(format!("Too many requests, retry in {retry_after}s."));
            Ok(req.into_response(response))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(burst: u32) -> RateLimitConfig {
        RateLimitConfig {
            per_second: NonZeroU32::MIN,
            burst: NonZeroU32::new(burst).unwrap(),
            trust_forwarded: false,
        }
    }

    #[test]
    fn ids_are_replaced_so_rows_of_a_resource_share_a_route() {
        assert_eq!(
            route_of("GET", "/api/v1/projects/12/tasks/87/"),
            "GET /api/v1/projects/{}/tasks/{}/"
        );
        assert_eq!(
            route_of("GET", "/api/v1/projects/13/tasks/1/"),
            route_of("GET", "/api/v1/projects/12/tasks/87/")
        );
        assert_eq!(
            route_of(
                "DELETE",
                "/api/v1/sessions/2f9a1c74-5b3e-4d21-9c8a-7e6f0b1d4a35"
            ),
            "DELETE /api/v1/sessions/{}"
        );
        // An encoded spelling of a path is the route it reaches, not a new one.
        assert_eq!(
            route_of("GET", "/api/v1/projects/%33/tasks/%38%37/"),
            "GET /api/v1/projects/{}/tasks/{}/"
        );
        assert_eq!(
            route_of("GET", "/api/v1/%70rojects/12/"),
            route_of("GET", "/api/v1/projects/12/")
        );
        // Words stay: they name the route.
        assert_eq!(route_of("GET", "/api/v1/user/me/"), "GET /api/v1/user/me/");
        assert_ne!(
            route_of("GET", "/api/v1/projects/"),
            route_of("POST", "/api/v1/projects/")
        );
    }

    #[test]
    fn a_burst_on_one_route_leaves_the_other_routes_alone() {
        let limiter = RouteLimiter::new(config(2), &[]);
        let user = || Caller::User(1);
        let projects = || route_of("GET", "/api/v1/projects/");
        assert!(limiter.check(user(), projects()).is_ok());
        assert!(limiter.check(user(), projects()).is_ok());
        assert!(limiter.check(user(), projects()).unwrap_err() >= 1);
        // Same caller, another route: a full budget.
        assert!(limiter
            .check(user(), route_of("GET", "/api/v1/events/"))
            .is_ok());
        // Another caller, same route: a full budget too.
        assert!(limiter.check(Caller::User(2), projects()).is_ok());
    }

    #[test]
    fn a_route_can_have_a_budget_of_its_own() {
        const TIGHT: &str = "POST /api/v1/formations/{}/rating/";
        let limiter = RouteLimiter::new(
            config(50),
            &[RouteBudget {
                route: TIGHT,
                per_second: 1,
                burst: 1,
            }],
        );
        let rating = || route_of("POST", "/api/v1/formations/4/rating/");
        assert_eq!(rating(), TIGHT);
        assert!(limiter.check(Caller::User(1), rating()).is_ok());
        assert!(limiter.check(Caller::User(1), rating()).is_err());
        // The same route on another row shares the budget; the default routes keep theirs.
        assert!(limiter
            .check(
                Caller::User(1),
                route_of("POST", "/api/v1/formations/5/rating/")
            )
            .is_err());
        assert!(limiter
            .check(Caller::User(1), route_of("GET", "/api/v1/formations/"))
            .is_ok());
    }

    #[test]
    fn a_disabled_limiter_lets_everything_through() {
        let limiter = RouteLimiter::disabled();
        for _ in 0..1_000 {
            assert!(limiter
                .check(Caller::Unknown, route_of("GET", "/api/v1/projects/"))
                .is_ok());
        }
    }

    /// Every budget of the table names a route the way requests are written.
    #[test]
    fn the_budget_table_uses_the_route_notation() {
        for budget in ROUTE_BUDGETS {
            let (method, path) = budget.route.split_once(' ').expect("METHOD /path");
            assert_eq!(route_of(method, path), budget.route);
            assert!(path.starts_with("/api/"), "{}", budget.route);
            assert!(
                budget.per_second > 0 && budget.burst > 0,
                "{}",
                budget.route
            );
        }
    }
}
