//! Handler-level tests: the real `/api` tree of `main.rs` (`JwtMiddleware` + `endpoints::config`)
//! served by `actix_web::test` against the shared test database, with JWTs signed like Core signs
//! them (MAIR-680: EdDSA, the lib's test key pair; the API only holds the public key). They cover what the query tests cannot see: the access checks, the validation and the
//! status codes of every handler.

pub mod access;
pub mod access_matrix;
pub mod flows;
pub mod mair_1084_project_on_hold;
pub mod mair_1085_project_budget;
pub mod mair_1086_project_milestones;
pub mod mair_1087_task_start_date;
pub mod mair_1088_project_member_roles;
pub mod mair_1089_project_activity;
pub mod mair_1196_project_responsible;
pub mod mair_1199_project_deadline;
pub mod mair_1200_closed_project_read_only;
pub mod mair_1228_global_search;
pub mod mair_1338_project_text_filter;
pub mod mair_1501_project_closure_history;
pub mod mair_534_negative_cases;
pub mod mair_680_session_keys;
pub mod mair_683_project_groups;
pub mod mair_688_rate_limit;
pub mod mair_691_template_ownership;
pub mod read_cache;
pub mod service;
pub mod statuses;
pub mod tasks;
pub mod token_refusals;

mod harness;
pub use harness::*;
