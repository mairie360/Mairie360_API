/// Builds the Postgres connection URL from its components: user, password and database name
/// percent-encoded, so any secret works (MAIR-427). Served by `mairie360_api_lib` since MAIR-1245.
pub use mairie360_api_lib::database::build_pg_url;

/// Session settings of every connection of the API, as the `options` parameter of the URL (sqlx
/// passes it to Postgres at startup).
///
/// `jit=off`: the API only runs short requests, but the planner estimates some of them (the
/// global search, the catalog of a learner) above `jit_above_cost`, so Postgres compiled them to
/// machine code on every execution, for more CPU than the query itself. Measured on the k6 seed
/// (MAIR-1406, 2026-12-14): the catalog of a learner runs in 51 ms with JIT and 11 ms without, its
/// k6 p95 drops from 76 to 36 ms; the global search under 20 clients from 238 to 205 ms.
pub const SESSION_OPTIONS: &str = "options[jit]=off";

/// The connection URL of the API: [`build_pg_url`] with the [`SESSION_OPTIONS`].
pub fn api_pg_url(user: &str, password: &str, host: &str, port: &str, name: &str) -> String {
    format!(
        "{}?{SESSION_OPTIONS}",
        build_pg_url(user, password, host, port, name)
    )
}
