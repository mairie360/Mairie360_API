//! Request logging without personal data (MAIR-290).
//!
//! actix's `Logger::default()` writes `%a "%r" %s %b "%{Referer}i" "%{User-Agent}i" %T`: `%r` is
//! the request line, query string included (`GET /api/v1/...?search=dupont`), and the `Referer`
//! carries the query of the front page that made the call. [`request_logger`] logs the method,
//! the path without the query, the status, the size and the duration only.
//!
//! Rule: a log describes a request by its type and context, never by the value it received.

use actix_web::body::MessageBody;
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::middleware::Logger;
use actix_web::Error;
use mairie360_api_lib::request_log::describe_error;
use tracing::Span;
use tracing_actix_web::{DefaultRootSpanBuilder, RootSpanBuilder};

/// The format of [`request_logger`]: client address, method, path (`%U`, without the query
/// string), status, body size, duration in seconds.
pub const REQUEST_LOG_FORMAT: &str = r#"%a "%{method}xi %U" %s %b %T"#;

/// actix's `Logger` with [`REQUEST_LOG_FORMAT`]: wrap the app with it instead of
/// `Logger::default()`.
#[must_use]
pub fn request_logger() -> Logger {
    Logger::new(REQUEST_LOG_FORMAT).custom_request_replace("method", |req| req.method().to_string())
}

/// What serde writes before the value it received (`invalid type: string "x"`, ``unknown variant
/// `x` ``): the value that follows is dropped, the word stays.
const VALUE_PREFIXES: [&str; 9] = [
    "unknown variant",
    "unknown field",
    "unsigned integer",
    "integer",
    "floating point",
    "boolean",
    "character",
    "string",
    "byte array",
];

/// An error text without the values it quotes.
///
/// The modules answer a refused body with the serde message of the field (`Invalid `group_id`:
/// invalid type: string "…", expected u64`): the caller reads back what it sent, the logs must
/// not keep it. Every double-quoted text goes, and the back-quoted text that follows one of
/// [`VALUE_PREFIXES`]; field names and expected variants stay.
#[must_use]
pub fn without_values(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['"', '`']) {
        let quote = rest[at..].chars().next().unwrap_or('"');
        let before = &rest[..at];
        let Some(len) = quoted_len(&rest[at + 1..], quote) else {
            // Unbalanced quote: nothing after it can be trusted.
            out.push_str(before.trim_end());
            return out;
        };
        let after = &rest[at + 1 + len + 1..];
        let is_value = quote == '"'
            || VALUE_PREFIXES
                .iter()
                .any(|prefix| before.trim_end().ends_with(prefix));
        if is_value {
            out.push_str(before.trim_end());
        } else {
            out.push_str(&rest[..at + 1 + len + 1]);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Length of a quoted text up to its closing quote, `\"` escapes included.
fn quoted_len(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (index, character) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' && quote == '"' {
            escaped = true;
        } else if character == quote {
            return Some(index);
        }
    }
    None
}

/// `TracingLogger` root span builder of the server: the lib's description of the error
/// ([`describe_error`]) through [`without_values`], because the modules' own refusals quote the
/// value they received.
pub struct ValueFreeRootSpanBuilder;

impl RootSpanBuilder for ValueFreeRootSpanBuilder {
    fn on_request_start(request: &ServiceRequest) -> Span {
        DefaultRootSpanBuilder::on_request_start(request)
    }

    fn on_request_end<B: MessageBody>(span: Span, outcome: &Result<ServiceResponse<B>, Error>) {
        let (status, error) = match outcome {
            Ok(response) => (response.status(), response.response().error()),
            Err(error) => (error.as_response_error().status_code(), Some(error)),
        };
        span.record("http.status_code", i32::from(status.as_u16()));
        let Some(error) = error else {
            span.record("otel.status_code", "OK");
            return;
        };
        let description = without_values(&describe_error(error));
        span.record("exception.message", description.as_str());
        span.record("exception.details", description.as_str());
        if status.is_client_error() {
            span.record("otel.status_code", "OK");
            tracing::warn!(error = %description, "request refused");
        } else {
            span.record("otel.status_code", "ERROR");
            tracing::error!(error = %description, "request failed");
        }
    }
}

#[cfg(test)]
mod value_tests {
    use super::without_values;

    #[test]
    fn mair_1233_a_refused_body_is_logged_without_the_value_it_quotes() {
        for (text, expected) in [
            (
                r#"Invalid `group_id`: invalid type: string "gdpr.marker@example.com", expected u64"#,
                "Invalid `group_id`: invalid type: string, expected u64",
            ),
            (
                "Invalid `status`: unknown variant `Markerzih`, expected one of `Todo`, `Active`",
                "Invalid `status`: unknown variant, expected one of `Todo`, `Active`",
            ),
            (
                "Invalid `body`: unknown field `marker`, expected `user_id`.",
                "Invalid `body`: unknown field, expected `user_id`.",
            ),
            (
                "Invalid `limit`: invalid value: integer `-4`, expected u32",
                "Invalid `limit`: invalid value: integer, expected u32",
            ),
            (
                r#"can not parse "Marker \" name" to a u64"#,
                "can not parse to a u64",
            ),
            (
                "Invalid `name`: must not be empty",
                "Invalid `name`: must not be empty",
            ),
            (
                "Invalid `body`: missing field `name`.",
                "Invalid `body`: missing field `name`.",
            ),
            (
                r#"Invalid `name`: string "never closed"#,
                "Invalid `name`: string",
            ),
        ] {
            assert_eq!(without_values(text), expected);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::request_logger;
    use actix_web::test as actix_test;
    use actix_web::{get, App, HttpRequest, HttpResponse};
    use std::sync::{Mutex, OnceLock};

    /// Collects what actix's `Logger` writes through the `log` facade.
    struct Captured(Mutex<Vec<String>>);

    impl log::Log for Captured {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
        fn flush(&self) {}
    }

    fn captured() -> &'static Captured {
        static CAPTURED: OnceLock<&'static Captured> = OnceLock::new();
        CAPTURED.get_or_init(|| {
            let captured: &'static Captured = Box::leak(Box::new(Captured(Mutex::new(Vec::new()))));
            log::set_logger(captured).expect("no other logger in the unit tests");
            log::set_max_level(log::LevelFilter::Info);
            captured
        })
    }

    #[get("/search")]
    async fn search(req: HttpRequest) -> HttpResponse {
        HttpResponse::Ok().body(req.query_string().to_string())
    }

    #[actix_web::test]
    async fn the_request_log_holds_no_query_string() {
        let captured = captured();
        let app = actix_test::init_service(App::new().wrap(request_logger()).service(search)).await;
        let req = actix_test::TestRequest::get()
            .uri("/search?search=gdpr.marker%40example.com")
            .insert_header(("Referer", "http://front/users?search=gdpr.marker"))
            .to_request();
        let body = actix_test::call_and_read_body(&app, req).await;
        assert_eq!(
            body, "search=gdpr.marker%40example.com",
            "the handler still reads the query"
        );

        let lines = captured.0.lock().unwrap().join("\n");
        assert!(lines.contains("\"GET /search\" 200"), "{lines}");
        assert!(!lines.contains("gdpr.marker"), "{lines}");
    }
}
