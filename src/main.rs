// An id read as `u64` and cast with `as i32` silently wraps (`2^32 + 1` becomes `1`, another row):
// convert with `mairie360_api_lib::database::db_interface::id_to_sql` / `id_from_sql` or
// `i32::try_from` instead (MAIR-422). Keep these lints on in every API generated from the template.
#![deny(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use actix_web::middleware::from_fn;
use actix_web::{web, App, HttpServer};

use mairie360_api::database::pg_url::api_pg_url;
use mairie360_api::endpoints::health::wait_for_postgres;
use mairie360_api::endpoints::swagger::{api_docs_enabled, ApiDoc, API_DOCS_ENABLED};
use mairie360_api::endpoints::{config_with, health};
use mairie360_api::modules::ModuleStates;
use mairie360_api::request_log::request_logger;

use mairie360_api::rate_limit::{route_rate_limit, RouteLimiter};
use mairie360_api_lib::env_manager::{get_critical_env_var, get_env_var};
use mairie360_api_lib::features::FeatureFlags;
use mairie360_api_lib::logging::telemetry::{init_telemetry, TracingLogger};
use mairie360_api_lib::request_log::{hide_query, restore_query, RedactedRootSpanBuilder};
use mairie360_api_lib::security::JwtMiddleware;
use mairie360_api_lib::state::AppState;

use utoipa_swagger_ui::SwaggerUi;

/// Postgres gets this many tries at startup, [`STARTUP_DB_RETRY_DELAY`] apart (about 30 s in all with
/// the 2 s timeout of each try), before the API gives up.
const STARTUP_DB_ATTEMPTS: u32 = 10;
const STARTUP_DB_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

//                                        -- MAIN FUNCTION --

fn main() -> std::io::Result<()> {
    // `mairie360-api document-check …` (MAIR-1273): the checker of the document templates, run by
    // the CI of mairie360/Templates from this image. Same binary, so Typst is shipped once.
    // Only picks the subcommand; nothing is authorised from the command line.
    // nosemgrep: rust.lang.security.args.args -- argv[0] is skipped, the arguments name a mode
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("document-check") {
        std::process::exit(i32::from(mairie360_api::document_check::run(&args[1..])));
    }
    actix_web::rt::System::new().block_on(serve())
}

async fn serve() -> std::io::Result<()> {
    // Logs on stdout in the format shared by every API (`RUST_LOG`, default `info`;
    // `LOG_FORMAT=json` for JSON lines), plus the trace export when `OTEL_EXPORTER_OTLP_ENDPOINT`
    // is set (MAIR-503); flushed on drop. The name is the default `OTEL_SERVICE_NAME`.
    let _telemetry = init_telemetry("mairie360-api");
    let redis_url = get_critical_env_var("REDIS_URL");
    let db_user = get_critical_env_var("DB_USER");
    let db_password = get_critical_env_var("DB_PASSWORD");
    let db_host = get_critical_env_var("DB_HOST");
    let db_port = get_critical_env_var("DB_PORT");
    let db_name = get_critical_env_var("DB_NAME");
    let pg_url = api_pg_url(&db_user, &db_password, &db_host, &db_port, &db_name);
    let state = AppState::new(redis_url.clone(), pg_url).await;
    // The lib keeps going without a pool when Postgres is unreachable: refuse to start instead, so
    // the pod restarts (with backoff) rather than staying up and answering 500 to every request.
    if !wait_for_postgres(&state, STARTUP_DB_ATTEMPTS, STARTUP_DB_RETRY_DELAY).await {
        tracing::error!("Postgres did not answer at startup, exiting");
        return Err(std::io::Error::other("Postgres unreachable at startup"));
    }
    let data = web::Data::new(state);
    // PDF documents (MAIR-1275): the templates of the binary are checked and serve at once; those
    // of the templates bucket are read now (bounded) and refreshed in the background, never on a
    // request.
    let documents = mairie360_api::documents::start_engine()
        .await
        .map_err(|error| {
            tracing::error!("Document templates: {error}");
            std::io::Error::other(error)
        })?;
    // Every module runs on the state of the server: one Postgres role, one pool.
    let modules = ModuleStates::from_state(&data, &redis_url, documents);
    let modules_data = web::Data::new(modules.clone());
    // The Core module only adds its own configuration to the application: it refuses to start
    // without the URL and the service secret of the authentication API, which checks the
    // passwords for it.
    let core = core_api::CoreModule::start().map_err(|error| {
        tracing::error!("Core module: {error}");
        std::io::Error::other(error)
    })?;
    let host = get_critical_env_var("HOST");
    let port = get_critical_env_var("PORT");
    let bind_address = format!("{}:{}", host, port);
    let docs_enabled = api_docs_enabled(get_env_var(API_DOCS_ENABLED).as_deref());
    tracing::info!(docs_enabled, "Swagger UI and OpenAPI document served");

    // Feature flags (MAIR-1461): read once, at startup, since the image is promoted from dev to
    // prod without a rebuild. App data of the whole application, so every module can hide the
    // routes of a feature that is off behind `mairie360_api_lib::features::feature_gate`.
    let feature_flags = FeatureFlags::from_env();
    tracing::info!(feature_flags = %feature_flags, "enabled feature flags");
    let feature_flags = web::Data::new(feature_flags);

    // One limiter for every worker (counters are per pod): a budget per caller and per route, see
    // `rate_limit`. `RATE_LIMIT_PER_SECOND=0` disables it.
    let rate_limiter = RouteLimiter::from_env();

    let server = HttpServer::new(move || {
        App::new()
            .app_data(data.clone())
            .app_data(modules_data.clone())
            // The stream of the notifications, for the modules whose actions notify an agent
            // (`notification::publish` once their transaction is committed).
            .app_data(modules.notification.hub.clone())
            .app_data(feature_flags.clone())
            .configure(|cfg| core.register(cfg))
            .app_data(rate_limiter.clone())
            // Method and path only, never the query string (MAIR-290, see `request_log`).
            .wrap(request_logger())
            // One span per request, including those refused by `JwtMiddleware`; it continues
            // the `traceparent` of the BFF. The query string is hidden from the span and given
            // back to the handlers: the WebSocket route of the Message module is opened with
            // values in its query string.
            .wrap(from_fn(restore_query))
            .wrap(TracingLogger::<RedactedRootSpanBuilder>::new())
            .wrap(from_fn(hide_query))
            // nosniff, and text/plain on the plain-text answers (MAIR-262).
            .wrap(mairie360_api::endpoints::headers::default_headers())
            // 1. Swagger UI and the OpenAPI document (public), only where explicitly enabled:
            //    dev and test stacks, never the production deployment.
            .configure(|cfg| {
                if docs_enabled {
                    cfg.service(
                        SwaggerUi::new("/swagger-ui/{_:.*}")
                            .external_url_unchecked("/api-docs/openapi.json", ApiDoc::openapi()),
                    );
                }
            })
            // 2. Public probes
            .service(health::health)
            .service(health::ready)
            // 3. Endpoints protected by the JWT, then limited per user (`wrap` order: the last one
            //    runs first, so the token is checked before the budget).
            .service(
                web::scope("/api")
                    .wrap(from_fn(route_rate_limit))
                    .wrap(JwtMiddleware)
                    .configure(config_with(modules.clone())),
            )
    })
    .bind(bind_address)?;

    let addr = server.addrs().first().copied();
    tokio::spawn(async move {
        if let Some(addr) = addr {
            tracing::info!("Server listening on http://{addr}");
        }
    });

    server.run().await
}
