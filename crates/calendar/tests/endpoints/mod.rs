//! Handler-level tests: the `/api` scope of `main.rs` (`JwtMiddleware` + `endpoints::config`)
//! served by `actix_web::test` against the shared test database, with JWTs signed like Core signs
//! them (MAIR-680: EdDSA, the lib's test key pair; the process only holds the public key). They cover the
//! refusals (401, 403, 404, 409) that the query tests cannot see, since the access rules are
//! applied by the handlers.

pub mod access;
pub mod access_matrix;
pub mod calendar;
pub mod calendar_cache;
pub mod creation;
pub mod input;
pub mod mair_1228_global_search;
pub mod mair_680_session_keys;
pub mod members;
pub mod participation;
pub mod path_ids;
pub mod rate_limit;
pub mod service;
pub mod token_refusals;
pub mod transactions;
pub mod validation;

mod harness;
pub use harness::*;
