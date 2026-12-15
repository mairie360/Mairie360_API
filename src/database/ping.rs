//! `SELECT 1`: the cheapest round-trip proving Postgres accepts queries (readiness probe). Served by
//! `mairie360_api_lib::database::query_views` since MAIR-1245.

pub use mairie360_api_lib::database::query_views::PingQueryView;
