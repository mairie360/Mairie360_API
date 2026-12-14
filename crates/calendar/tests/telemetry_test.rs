//! OpenTelemetry tracing (MAIR-503, `mairie360_api_lib::logging::telemetry`): each request of
//! this API yields a root span carrying the route and the status, continues an incoming
//! `traceparent`, carries the SQL it ran as span events, and leaves without the query string.
//! The redaction of the logs and spans themselves is tested in the lib.
//!
//! These tests install a `tracing` subscriber on their thread: they run in a test binary of their
//! own and one at a time. Next to tests running without a subscriber, the cached callsite interest
//! can drop the SQL events of a span.

#[allow(dead_code, unused_imports)]
mod common;
#[allow(dead_code, unused_imports, unused_macros)]
#[path = "endpoints/harness.rs"]
mod harness;

use serial_test::serial;

use actix_web::test::TestRequest;
use actix_web::App;
use chrono::{Duration, SecondsFormat, Utc};
use mairie360_api_lib::logging::telemetry::opentelemetry::{global, Value};
use mairie360_api_lib::logging::telemetry::opentelemetry_sdk::propagation::TraceContextPropagator;
use mairie360_api_lib::logging::telemetry::opentelemetry_sdk::trace::{
    InMemorySpanExporter, SdkTracerProvider, SimpleSpanProcessor, SpanData,
};
use mairie360_api_lib::logging::telemetry::{trace_layer, tracer_provider, TracingLogger};
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::layer::SubscriberExt;

use crate::common::create_user;
use harness::{bearer, TestContext};

const CALENDAR: &str = "/api/v1/calendar";
const CALENDAR_ROUTE: &str = "GET /api/v1/calendar";

/// Same mounting as `main.rs`, `TracingLogger` around the `/api` scope.
macro_rules! init_traced_app {
    ($ctx:expr) => {
        actix_web::test::init_service(
            App::new()
                .wrap(TracingLogger::default())
                .app_data($ctx.state.clone())
                .service(
                    actix_web::web::scope("/api")
                        .wrap(mairie360_api_lib::security::JwtMiddleware)
                        .configure(calendar_api::endpoints::config),
                ),
        )
        .await
    };
}

/// Provider exporting to memory through the lib's redaction, and the subscriber feeding
/// it, installed for the current thread.
fn in_memory_tracing() -> (InMemorySpanExporter, SdkTracerProvider, DefaultGuard) {
    global::set_text_map_propagator(TraceContextPropagator::new());
    let exporter = InMemorySpanExporter::default();
    let provider = tracer_provider(SimpleSpanProcessor::new(exporter.clone()), "calendar-api");
    let guard = tracing::subscriber::set_default(
        tracing_subscriber::registry().with(trace_layer(&provider)),
    );
    (exporter, provider, guard)
}

fn request_span(exporter: &InMemorySpanExporter, provider: &SdkTracerProvider) -> SpanData {
    provider.force_flush().expect("flush the spans");
    let spans = exporter.get_finished_spans().unwrap();
    spans
        .iter()
        .find(|span| span.name == CALENDAR_ROUTE)
        .cloned()
        .unwrap_or_else(|| panic!("no span named {CALENDAR_ROUTE}: {spans:#?}"))
}

fn attribute<'a>(span: &'a SpanData, key: &str) -> Option<&'a Value> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| &kv.value)
}

#[actix_web::test]
#[serial]
async fn a_request_is_exported_as_a_span_with_its_sql() {
    let (exporter, provider, _guard) = in_memory_tracing();
    let ctx = TestContext::new().await;
    let user = create_user(&ctx.db, "Telemetry", Some("User")).await;
    let app = init_traced_app!(ctx);
    exporter.reset();

    let trace_id = "4bf92f3577b34da6a3ce929d0e0e4736";
    let start = Utc::now();
    let end = start + Duration::days(7);
    let request = TestRequest::get()
        .uri(&format!(
            "{CALENDAR}?start={}&end={}",
            start.to_rfc3339_opts(SecondsFormat::Secs, true),
            end.to_rfc3339_opts(SecondsFormat::Secs, true)
        ))
        .insert_header(bearer(user))
        .insert_header(("traceparent", format!("00-{trace_id}-00f067aa0ba902b7-01")))
        .to_request();
    let response = actix_web::test::call_service(&app, request).await;
    assert!(response.status().is_success(), "{}", response.status());
    // The root span closes with the response body: drop it before reading the exported spans.
    drop(response);

    let span = request_span(&exporter, &provider);
    assert_eq!(
        span.span_context.trace_id().to_string(),
        trace_id,
        "the incoming traceparent must be continued"
    );
    assert_eq!(attribute(&span, "http.status_code"), Some(&Value::I64(200)));
    assert_eq!(attribute(&span, "http.route"), Some(&Value::from(CALENDAR)));
    assert_eq!(
        attribute(&span, "http.target"),
        Some(&Value::from(CALENDAR)),
        "the query string must not be exported"
    );
    assert_eq!(attribute(&span, "http.client_ip"), None);
    assert_eq!(
        attribute(&span, "service.name"),
        None,
        "service.name belongs to the resource"
    );

    // `sqlx` logs each statement as a `sqlx::query` event; the values stay bound parameters.
    let has_sql = span.events.iter().any(|event| {
        let has = |key: &str| event.attributes.iter().any(|kv| kv.key.as_str() == key);
        has("db.statement")
            && event
                .attributes
                .iter()
                .any(|kv| kv.key.as_str() == "target" && kv.value == Value::from("sqlx::query"))
    });
    assert!(
        has_sql,
        "the SQL run by the handler must be attached to its span: {:#?}",
        span.events
    );
}

#[actix_web::test]
#[serial]
async fn a_refused_request_still_gets_its_span() {
    let (exporter, provider, _guard) = in_memory_tracing();
    let ctx = TestContext::new().await;
    let app = init_traced_app!(ctx);
    exporter.reset();

    // No JWT: `JwtMiddleware` refuses before the handler runs.
    let _ = actix_web::test::try_call_service(&app, TestRequest::get().uri(CALENDAR).to_request())
        .await;

    let span = request_span(&exporter, &provider);
    assert_eq!(attribute(&span, "http.status_code"), Some(&Value::I64(401)));
}
