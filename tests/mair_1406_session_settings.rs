//! MAIR-1406: every session of the API runs with JIT off. Postgres used to compile the plans it
//! estimated above `jit_above_cost` (the global search, the catalog of a learner) on every
//! execution, which cost more CPU than the queries and failed the k6 staging gate.

mod common;

use mairie360_api::database::pg_url::SESSION_OPTIONS;
use mairie360_api_lib::database::db_interface::{ApiRequestDto, QueryParam};
use mairie360_api_lib::state::AppState;
use serde::Deserialize;

use common::api_db_url;

/// Nothing listens on port 1: the query declares no cache key, so Redis is never used.
const UNREACHABLE_REDIS: &str = "redis://127.0.0.1:1";

/// Whether the session runs with JIT on (`current_setting('jit')`).
#[derive(Deserialize)]
struct JitIsOn;

impl ApiRequestDto for JitIsOn {
    fn query_sql(&self) -> &'static str {
        "SELECT current_setting('jit')::boolean"
    }

    fn query_params(&self) -> &[QueryParam] {
        &[]
    }
}

async fn jit_is_on(url: String) -> bool {
    AppState::new(UNREACHABLE_REDIS.to_owned(), url)
        .await
        .get_smart_db()
        .fetch_scalar::<bool, _>(&JitIsOn)
        .await
        .expect("jit setting")
}

#[actix_web::test]
async fn mair_1406_the_api_sessions_run_without_jit() {
    let url = api_db_url().await;
    assert!(!jit_is_on(format!("{url}?{SESSION_OPTIONS}")).await);
}

/// The setting comes from the URL, not from the test database: without it, JIT is on.
#[actix_web::test]
async fn mair_1406_a_session_without_the_options_keeps_the_server_default() {
    assert!(jit_is_on(api_db_url().await).await);
}
