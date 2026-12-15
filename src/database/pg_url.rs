use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

/// Builds the Postgres connection URL from its components.
///
/// The user, password and database name are percent-encoded, so any secret works,
/// including one containing `/`, `@`, `:`, `#`, `%` or a space. sqlx decodes them
/// back when it parses the URL. The host and port are used as-is.
pub fn build_pg_url(user: &str, password: &str, host: &str, port: &str, name: &str) -> String {
    format!(
        "postgres://{}:{}@{}:{}/{}",
        utf8_percent_encode(user, NON_ALPHANUMERIC),
        utf8_percent_encode(password, NON_ALPHANUMERIC),
        host,
        port,
        utf8_percent_encode(name, NON_ALPHANUMERIC)
    )
}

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
