use crate::endpoints::health::HealthDoc;
use utoipa::openapi::schema::{ObjectBuilder, Type};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityRequirement, SecurityScheme};
use utoipa::openapi::{ContentBuilder, ResponseBuilder};
use utoipa::{Modify, OpenApi};

/// Name of the JWT security scheme declared in the spec.
pub const BEARER_AUTH: &str = "jwt";

/// Path prefix of the routes wrapped by `JwtMiddleware` in `main.rs`.
const PROTECTED_PREFIX: &str = "/api/";

/// Environment variable that serves Swagger UI (`/swagger-ui/`) and the OpenAPI document
/// (`/api-docs/openapi.json`) when set to `true`. Dev and test stacks set it (ZAP, k6 and newman
/// read the spec from the running API); production leaves it unset, consumers get the contract from
/// the published `@mairie360/<name>-api-openapi` package.
pub const API_DOCS_ENABLED: &str = "API_DOCS_ENABLED";

/// Whether the value of [`API_DOCS_ENABLED`] enables the docs: only `true` (case-insensitive) does,
/// an absent or any other value keeps them off.
#[must_use]
pub fn api_docs_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// What the server documents itself: the probes. The modules bring the rest.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Mairie 360 API",
        description = "The single business API of the **Mairie 360** platform. Every route under \
            `/api` requires the session JWT (`Authorization: Bearer <jwt>`); error responses \
            (`4xx`, `5xx`) carry a `text/plain` body holding the message."
    ),
    tags(
        (name = "probes", description = "Unauthenticated liveness (`/health`) and readiness (`/ready`) probes, used by Docker and Kubernetes.")
    ),
    nest((path = "/", api = HealthDoc))
)]
struct ServerDoc;

/// Tags a module documents for its own standalone document, which the server already has.
const SERVER_TAGS: [&str; 1] = ["probes"];

/// The OpenAPI document of the whole API: the server's probes plus the `/api/**` operations,
/// schemas and tags of every module. This is what `/api-docs/openapi.json` serves and what
/// `cargo open_api` prints for the contract package.
pub struct ApiDoc;

impl OpenApi for ApiDoc {
    fn openapi() -> utoipa::openapi::OpenApi {
        let mut document = ServerDoc::openapi();
        // One call per module, in the order the modules are mounted.
        merge_module(
            &mut document,
            calendar_api::endpoints::swagger::ApiDoc::openapi(),
        );
        merge_module(
            &mut document,
            project_api::endpoints::swagger::ApiDoc::openapi(),
        );
        SecurityAddon.modify(&mut document);
        RateLimitAddon.modify(&mut document);
        document
    }
}

/// Adds what a module documents under `/api/` to `document`. Its probes, servers and title
/// belong to the API it used to be: the server has one of each.
///
/// # Panics
///
/// When the module documents an operation or a schema name `document` already has: utoipa would
/// keep the first one silently and the contract would describe the wrong route or body.
fn merge_module(document: &mut utoipa::openapi::OpenApi, mut module: utoipa::openapi::OpenApi) {
    module
        .paths
        .paths
        .retain(|path, _| path.starts_with(PROTECTED_PREFIX));
    module.servers = None;
    if let Some(tags) = module.tags.as_mut() {
        tags.retain(|tag| !SERVER_TAGS.contains(&tag.name.as_str()));
    }

    for path in module.paths.paths.keys() {
        assert!(
            !document.paths.paths.contains_key(path),
            "two modules document `{path}`"
        );
    }
    if let (Some(known), Some(added)) = (document.components.as_ref(), module.components.as_ref()) {
        for (name, schema) in &added.schemas {
            if let Some(existing) = known.schemas.get(name) {
                assert!(
                    existing == schema,
                    "two modules define a different schema named `{name}`"
                );
            }
        }
    }
    document.merge(module);
}

/// Declares the authentication of every operation, mirroring the `main.rs` wiring: the
/// `jwt` bearer scheme is required at the top level (every `/api/**` route sits behind
/// `JwtMiddleware`), and each operation outside `/api/` is marked public with `security: []`.
///
/// The ZAP OpenAPI coverage gate (mairie360/CICD `tests/zap/zap_hooks.py`) reads this to tell
/// which operations must be reached with a non-401/403 answer, and consumers see which routes
/// need a token.
struct SecurityAddon;

impl Modify for SecurityAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        openapi
            .components
            .get_or_insert_with(Default::default)
            .add_security_scheme(
            BEARER_AUTH,
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("JWT")
                    .description(Some(
                        "Session JWT issued by Core_API: EdDSA (Ed25519) signed with Core's key, \
                             checked against `JWT_PUBLIC_KEY` (header `kid`; claims `sub`, `role`, \
                             `exp`, `iss` `mairie360-core`, `aud` `mairie360`). HS256 tokens are \
                             always refused (MAIR-680).",
                    ))
                    .build(),
            ),
        );
        openapi.security = Some(vec![SecurityRequirement::new(
            BEARER_AUTH,
            Vec::<String>::new(),
        )]);

        for (path, item) in openapi.paths.paths.iter_mut() {
            if path.starts_with(PROTECTED_PREFIX) {
                continue;
            }
            let operations = [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.options,
                &mut item.head,
                &mut item.patch,
                &mut item.trace,
            ];
            for operation in operations.into_iter().flatten() {
                operation.security = Some(Vec::new());
            }
        }
    }
}

/// Adds the `429` of the per-user rate limiter to every operation that requires a JWT: the limiter
/// answers before any handler runs, so the handlers cannot declare it.
struct RateLimitAddon;

impl Modify for RateLimitAddon {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let too_many_requests = ResponseBuilder::new()
            .description(
                "The caller sent more requests than their rate limit allows (per user, 20 per second \
                 with bursts of 50 by default; the counters are kept per instance of the API). \
                 `Retry-After` and `X-RateLimit-After` give the delay in seconds (at least 1).",
            )
            .content(
                "text/plain",
                ContentBuilder::new()
                    .schema(Some(ObjectBuilder::new().schema_type(Type::String)))
                    .example(Some(serde_json::json!("Too many requests, retry in 1s.")))
                    .build(),
            )
            .build();
        for item in openapi.paths.paths.values_mut() {
            let operations = [
                &mut item.get,
                &mut item.put,
                &mut item.post,
                &mut item.delete,
                &mut item.options,
                &mut item.head,
                &mut item.patch,
                &mut item.trace,
            ];
            for operation in operations.into_iter().flatten() {
                // `None` inherits the global `jwt` requirement; only `security: []` is public.
                if operation.security.as_ref().is_none_or(|s| !s.is_empty()) {
                    // A module that documents its own `429` keeps it.
                    operation
                        .responses
                        .responses
                        .entry("429".to_string())
                        .or_insert_with(|| too_many_requests.clone().into());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn spec() -> Value {
        serde_json::from_str(&ApiDoc::openapi().to_json().unwrap()).unwrap()
    }

    #[test]
    fn api_docs_are_off_unless_explicitly_enabled() {
        assert!(api_docs_enabled(Some("true")));
        assert!(api_docs_enabled(Some(" TRUE ")));
        assert!(!api_docs_enabled(None));
        assert!(!api_docs_enabled(Some("")));
        assert!(!api_docs_enabled(Some("1")));
        assert!(!api_docs_enabled(Some("false")));
    }

    /// Two modules documenting the same path would silently lose one of the two operations.
    #[test]
    #[should_panic(expected = "two modules document `/api/v1/")]
    fn merging_a_module_twice_is_refused() {
        let mut document = ServerDoc::openapi();
        merge_module(
            &mut document,
            project_api::endpoints::swagger::ApiDoc::openapi(),
        );
        merge_module(
            &mut document,
            project_api::endpoints::swagger::ApiDoc::openapi(),
        );
    }

    /// The probes of a module are the ones of the API it used to be: the server keeps its own.
    #[test]
    fn a_module_brings_only_its_api_operations() {
        let mut document = utoipa::openapi::OpenApi::default();
        merge_module(
            &mut document,
            project_api::endpoints::swagger::ApiDoc::openapi(),
        );
        assert!(!document.paths.paths.is_empty());
        assert!(document
            .paths
            .paths
            .keys()
            .all(|path| path.starts_with(PROTECTED_PREFIX)));
        assert!(document.servers.is_none());
    }

    #[test]
    fn declares_the_bearer_scheme_at_the_top_level() {
        let spec = spec();
        assert_eq!(
            spec["components"]["securitySchemes"][BEARER_AUTH]["scheme"],
            "bearer"
        );
        assert_eq!(spec["security"], serde_json::json!([{ BEARER_AUTH: [] }]));
    }

    #[test]
    fn marks_every_operation_outside_api_as_public() {
        let spec = spec();
        for (path, item) in spec["paths"].as_object().unwrap() {
            if path.starts_with(PROTECTED_PREFIX) {
                continue;
            }
            for (method, operation) in item.as_object().unwrap() {
                assert_eq!(
                    operation["security"],
                    serde_json::json!([]),
                    "{method} {path} should be public"
                );
            }
        }
    }
}
