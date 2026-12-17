//! Handler-level regression tests: the real route tree of `main.rs`
//! (`/api` + `JwtMiddleware` + `endpoints::config`) served by `actix_web::test`
//! against the shared test database, with JWTs signed like Core signs them (MAIR-680: EdDSA,
//! the lib's test key pair; the API only holds the public key) and a mock file storage.

pub mod access_denials;
pub mod access_matrix;
pub mod admin_guard;
pub mod admin_reads;
pub mod catalog;
pub mod enrolment;
pub mod formation_access;
pub mod mair_1150_admin;
pub mod mair_1150_learner;
pub mod mair_1216_admin_catalog;
pub mod mair_1228_global_search;
pub mod mair_1312_admin_extractor;
pub mod mair_1322_uploads;
pub mod mair_1323_uncompletion;
pub mod mair_1339_certificates_cap;
pub mod mair_1433_reviews;
pub mod mair_534_negative_cases;
pub mod mair_680_session_keys;
pub mod mair_817_learners;
pub mod module_access;
pub mod rate_limit;
pub mod readiness;
pub mod token_refusals;

mod harness;
pub use harness::*;
