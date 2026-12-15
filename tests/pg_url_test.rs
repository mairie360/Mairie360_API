use mairie360_api::database::pg_url::{api_pg_url, build_pg_url};
use percent_encoding::percent_decode_str;
use sqlx::postgres::PgConnectOptions;
use std::str::FromStr;
use url::Url;

fn decode(component: &str) -> String {
    percent_decode_str(component)
        .decode_utf8()
        .expect("component must be valid UTF-8")
        .into_owned()
}

#[test]
fn plain_password_is_unchanged() {
    assert_eq!(
        build_pg_url("postgres", "postgres", "db", "5432", "postgres"),
        "postgres://postgres:postgres@db:5432/postgres"
    );
}

#[test]
fn reserved_characters_are_encoded() {
    assert_eq!(
        build_pg_url("user", "a/b@c:d#e%f g", "db", "5432", "postgres"),
        "postgres://user:a%2Fb%40c%3Ad%23e%25f%20g@db:5432/postgres"
    );
}

/// Parses the URL the way sqlx does (`url::Url`, then percent-decoding of the
/// user, password and database) and checks every component comes back intact.
#[test]
fn components_round_trip_through_url_parsing() {
    let password = "p/@:#% ?&=+[]\\x";
    let url = build_pg_url("app user", password, "db.internal", "6543", "mairie db");
    let parsed = Url::parse(&url).expect("the URL must be valid");

    assert_eq!(parsed.scheme(), "postgres");
    assert_eq!(decode(parsed.username()), "app user");
    assert_eq!(parsed.password().map(decode).as_deref(), Some(password));
    assert_eq!(parsed.host_str(), Some("db.internal"));
    assert_eq!(parsed.port(), Some(6543));
    assert_eq!(decode(parsed.path().trim_start_matches('/')), "mairie db");
}

#[test]
fn base64_password_with_slash_round_trips() {
    // Shape of the generated secrets that broke the first dry-run deployment.
    let password = "q8Zr/Xk+2Lw9/aB3dE==";
    let url = build_pg_url("postgres", password, "db", "5432", "postgres");
    let parsed = Url::parse(&url).expect("the URL must be valid");

    assert_eq!(parsed.port(), Some(5432));
    assert_eq!(parsed.password().map(decode).as_deref(), Some(password));
}

/// MAIR-1406: the API opens every session with JIT off. sqlx must read the setting from the URL,
/// and it must not hide the credentials or the database.
#[test]
fn mair_1406_the_api_url_turns_jit_off_for_every_session() {
    // Reserved characters in the password, as the generated secrets have (not a real secret).
    let password = "test/pass+word=";
    let url = api_pg_url(
        "mairie360_api",
        password,
        "db",
        "5432",
        "mairie_360_database",
    );
    let options = PgConnectOptions::from_str(&url).expect("sqlx must parse the URL");

    assert_eq!(options.get_options(), Some("-c jit=off"));
    assert_eq!(options.get_username(), "mairie360_api");
    assert_eq!(options.get_host(), "db");
    assert_eq!(options.get_port(), 5432);
    assert_eq!(options.get_database(), Some("mairie_360_database"));
    let parsed = Url::parse(&url).expect("the URL must be valid");
    assert_eq!(parsed.password().map(decode).as_deref(), Some(password));
}

#[test]
fn mair_1406_the_api_url_is_the_plain_url_plus_the_session_options() {
    assert_eq!(
        api_pg_url("postgres", "postgres", "db", "5432", "postgres"),
        "postgres://postgres:postgres@db:5432/postgres?options[jit]=off"
    );
}
